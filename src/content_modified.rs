//! Optional, read-only local folder dates. Only active tabs schedule work.
//! The listing supplies the cache lifetime. A write one level down dirties
//! that folder alone and never changes filesystem metadata.
use super::*;
use std::cell::Cell;

pub(super) fn supported(browser: &Schnauz, tab: &Tab) -> bool {
    tab.remote.is_none()
        && tab.network.is_none()
        && !tab.result_tab
        && !browser.network_volume_path(&tab.current_dir)
}

pub(super) fn enabled(browser: &Schnauz, tab: &Tab) -> bool {
    tab.list_layout.contains(Column::ContentModified)
        && (tab.view == ViewMode::List || tab.sort_key == SortKey::ContentModified)
        && supported(browser, tab)
}

fn date(path: &Path, cancel: &AtomicBool) -> Option<SystemTime> {
    let dir = fs::symlink_metadata(path).ok()?;
    if !dir.is_dir() {
        return None;
    }
    let mut latest = dir.modified().ok()?;
    for child in fs::read_dir(path).ok()? {
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        let child = child.ok()?;
        // DirEntry metadata does not follow links. Never open file contents.
        if child.file_type().ok()?.is_file() {
            latest = latest.max(child.metadata().ok()?.modified().ok()?);
        }
    }
    Some(latest)
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    project: Option<u64>,
    tab: u64,
    generation: u64,
    root: PathBuf,
    hidden: bool,
}
impl Key {
    fn new(browser: &Schnauz, tab: &Tab) -> Self {
        Self {
            project: browser.projects.active,
            tab: tab.id,
            generation: tab.load_gen,
            root: tab.current_dir.clone(),
            hidden: tab.show_hidden,
        }
    }
}

struct Pending {
    key: Key,
    cancel: Arc<AtomicBool>,
    running: Rc<Cell<bool>>,
    full: bool,
    dirty: HashSet<PathBuf>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct Tracker(HashMap<usize, Pending>);

impl Tracker {
    pub(super) fn update(
        &mut self,
        browser: &Schnauz,
        changes: HashSet<PathBuf>,
        cx: &mut Context<Schnauz>,
    ) {
        self.0.retain(|pane, job| {
            browser.panes.get(*pane).is_some_and(|p| {
                let tab = p.active_tab();
                enabled(browser, tab)
                    && job.key == Key::new(browser, tab)
                    && !tab.local_loading
                    && tab.entry_filter != EntryFilter::Files
            })
        });
        for (pane, p) in browser.panes.iter().enumerate() {
            let tab = p.active_tab();
            if !enabled(browser, tab)
                || tab.local_loading
                || tab.listing_dirty
                || tab.listing_error.is_some()
                || tab.entry_filter == EntryFilter::Files
            {
                continue;
            }
            let job = self.0.entry(pane).or_insert_with(|| Pending {
                key: Key::new(browser, tab),
                cancel: Arc::default(),
                running: Rc::default(),
                full: true,
                dirty: HashSet::new(),
            });
            for path in &changes {
                if path.parent() == Some(tab.current_dir.as_path()) {
                    if job.dirty.len() >= 512 {
                        job.full = true;
                        break;
                    }
                    job.dirty.insert(path.clone());
                }
            }
            if job.running.get() || (!job.full && job.dirty.is_empty()) {
                continue;
            }
            let names: Vec<_> = tab
                .visible_entries()
                .filter(|e| {
                    e.is_folder()
                        && (job.full || job.dirty.contains(&tab.current_dir.join(&e.name)))
                })
                .map(|e| e.name.clone())
                .collect();
            job.dirty.clear();
            job.full = false;
            if names.is_empty() {
                continue;
            }
            job.running.set(true);
            let running = job.running.clone();
            let key = job.key.clone();
            let cancel = job.cancel.clone();
            cx.spawn(async move |this, cx| {
                let root = key.root.clone();
                let stop = cancel.clone();
                let result = workers::run("schnauz-content-modified", move || {
                    let mut dates = HashMap::new();
                    for name in names {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        let value = date(&root.join(&name), &stop);
                        dates.insert(name, value);
                    }
                    dates
                })
                .await;
                running.set(false);
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let _ = this.update(cx, |this, cx| {
                    let Some(tab) = this.panes.get(pane).map(|p| p.active_tab()) else {
                        return;
                    };
                    if !enabled(this, tab) || Key::new(this, tab) != key {
                        return;
                    }
                    let Ok(dates) = result else {
                        this.set_notice("Could not read folder content dates.".into(), cx);
                        return;
                    };
                    let tab = this.tab_mut(pane);
                    for entry in &mut tab.entries {
                        if let Some(value) = dates.get(&entry.name) {
                            entry.content_modified = *value;
                        }
                    }
                    if tab.sort_key == SortKey::ContentModified {
                        this.sort_tab(pane);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_regular_files_can_advance_the_folder_date() {
        let root = crate::tests::scratch("content-modified");
        let nested = root.join("nested");
        fs::create_dir(&nested).unwrap();
        let deep = nested.join("deep");
        fs::write(&deep, "new").unwrap();
        std::os::unix::fs::symlink(&deep, root.join("link")).unwrap();
        let file = root.join("direct");
        fs::write(&file, "old").unwrap();
        let stamp = |sec| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(sec);
        let set = |path: &Path, sec| fs::File::open(path).unwrap().set_modified(stamp(sec)).unwrap();
        set(&file, 100);
        set(&root, 200);
        let cancel = AtomicBool::new(false);
        assert_eq!(date(&root, &cancel), Some(stamp(200)));
        set(&file, 300);
        assert_eq!(date(&root, &cancel), Some(stamp(300)));
        assert_eq!(fs::metadata(&root).unwrap().modified().unwrap(), stamp(200));
        cancel.store(true, Ordering::Release);
        assert_eq!(date(&root, &cancel), None);
        fs::remove_dir_all(root).unwrap();
    }
}
