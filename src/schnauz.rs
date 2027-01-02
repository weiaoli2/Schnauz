//! Schnauz's project controls and application chrome.
use super::*;
use crate::projects::{Layout, Library, SavedPane, SavedTab};

#[derive(Clone, Copy)]
pub(super) enum ProjectSeed {
    Copy(Option<u64>),
    Child(u64),
}

/// Bake the red into the symbol so AppKit cannot tint it yellow or grey.
fn removal_warning_icon() -> Option<objc2::rc::Retained<NSImage>> {
    use objc2::AnyThread;
    use objc2_app_kit::NSImageSymbolConfiguration;

    let symbol = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str("exclamationmark.triangle.fill"), None,
    )?;
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(
        128., unsafe { objc2_app_kit::NSFontWeightRegular },
    );
    let mask = symbol.imageWithSymbolConfiguration(&config)?.TIFFRepresentation()?;
    let mut pixels = image::load_from_memory(&mask.to_vec()).ok()?.into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0 = [235, 38, 45, pixel.0[3]];
    }
    let mut png = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut png, image::ImageFormat::Png).ok()?;
    let icon = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png.get_ref()))?;
    icon.setTemplate(false);
    icon.setAccessibilityDescription(Some(&NSString::from_str("Warning: permanent project removal")));
    Some(icon)
}

fn home_layout() -> Layout {
    Layout {
        panes: vec![SavedPane { tabs: vec![SavedTab {
            path: home_dir(), view: "list".into(), sort: "none".into(),
            ascending: true, filter: Default::default(), show_hidden: false, network: None,
        }], active: 0 }],
        active_pane: 0, split_ratio: 0.5,
    }
}

pub(super) struct ProjectSession {
    pub panes: Vec<Pane>,
    pub active_pane: usize,
    pub split_ratio: f32,
}

pub(super) fn capture_panes_layout(source: &[Pane], source_active: usize, source_ratio: f32, skip: Option<u64>, append: Option<(usize, &Tab)>) -> Layout {
        let mut panes = Vec::new();
        let mut active_pane = 0;
        for (index, pane) in source.iter().enumerate() {
            let mut tabs = Vec::new();
            let mut active = 0;
            let extra = append.filter(|(p, _)| *p == index).map(|(_, tab)| tab);
            let selected = if extra.is_some() { pane.tabs.len() } else { pane.active };
            for (tab_index, tab) in pane.tabs.iter().chain(extra).enumerate() {
                if skip == Some(tab.id) || (tab.result_tab && tab.terminal.is_none()) { continue; }
                if tab.remote.is_some() && tab.terminal.as_ref().and_then(|s| s.ssh.as_ref()).is_some() {
                    if tab_index <= selected { active = tabs.len(); }
                    tabs.push(tab.terminal.as_ref().unwrap().ssh.as_ref().unwrap().saved_local());
                } else if tab.remote.is_none() {
                    if tab_index <= selected {
                        active = tabs.len();
                    }
                    tabs.push(SavedTab {
                        path: tab.current_dir.clone(),
                        view: view_mode_key(tab.view).into(),
                        sort: sort_key_name(tab.sort_key).into(),
                        ascending: tab.sort_asc,
                        filter: tab.entry_filter,
                        show_hidden: tab.show_hidden,
                        network:tab.network.clone(),
                    });
                }
            }
            if !tabs.is_empty() {
                if index <= source_active {
                    active_pane = panes.len();
                }
                panes.push(SavedPane { tabs, active });
            }
        }
        Layout {
            panes,
            active_pane,
            split_ratio: source_ratio,
        }
    }


impl Schnauz {
    pub(super) fn render_hidden_button(&self, pane: usize, cx: &Context<Self>) -> AnyElement {
        let t = theme();
        let shown = self.tab(pane).show_hidden;
        div()
            .id(("hidden-toggle", pane))
            .flex_none()
            .w(px(24.0))
            .h(px(22.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .when(shown, |d| d.bg(rgb(t.surface)))
            .hover(|d| d.bg(rgb(t.hover)))
            .tooltip(tip(if shown {
                "Hide hidden files and folders"
            } else {
                "Show hidden files and folders"
            }))
            .child(ui_icon(if shown { Icon::Eye } else { Icon::EyeOff }, 17., rgb(if shown { t.accent } else { t.text_muted })))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_hidden_preserving_selection(pane, cx)))
            .into_any_element()
    }

    pub(super) fn copy_with_feedback(
        &mut self,
        pane: usize,
        paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        if !copy_files_to_pasteboard(paths) {
            self.set_notice("Couldn't copy these items to the clipboard.".into(), cx);
            return;
        }
        let message = if paths.len() == 1 {
            let kind = if is_browsable_folder(&paths[0], paths[0].is_dir()) {
                "folder"
            } else {
                "file"
            };
            format!("Copied {kind} ‘{}’", path_label(&paths[0]))
        } else {
            format!(
                "Copied {} items · {}",
                paths.len(),
                paths
                    .iter()
                    .take(3)
                    .map(|p| path_label(p))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        self.tab_mut(pane).copy_feedback = Some((message, Instant::now()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(6)).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    pub(super) fn render_copy_feedback(&self, pane: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let message = self.tab(pane).copy_feedback.as_ref()
            .filter(|(_, start)| start.elapsed() < Duration::from_secs(6))
            .map(|(message, _)| format!("✓ {message}"));
        let quick = self.render_quick_find(pane, cx);
        if message.is_none() && quick.is_none() { return None; }
        let t = theme();
        Some(
            div()
                .absolute()
                .left_3()
                .bottom_3()
                .max_w(relative(0.75))
                .min_w_0().flex().flex_col().gap_1()
                .px_3()
                .py_2()
                .rounded_lg()
                .border_1()
                .border_color(rgb(t.border))
                .bg(rgb(t.surface))
                .shadow_md()
                .text_size(px(UI_SMALL_FONT_SIZE))
                .text_color(rgb(t.text))
                .children(quick)
                .children(message.map(|message| div().truncate().child(message)))
                .into_any_element(),
        )
    }

    pub(super) fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let pane = self.active_pane;
        // Finder's copied file objects retain ordinary copy/paste behavior.
        let files = pasteboard_file_paths();
        if !files.is_empty() {
            let dir = self.tab(pane).current_dir.clone();
            if self.tab(pane).remote.is_some() {
                self.upload_to_remote(pane, dir, files, cx);
            } else {
                self.copy_items(dir, files, cx);
            }
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        self.navigate_pasted_path(&text, cx);
    }

    pub(super) fn navigate_pasted_path(&mut self, text: &str, cx: &mut Context<Self>) {
        let pane = self.active_pane;
        let destination = match crate::clipboard_path::resolve(text, &home_dir()) {
            Ok(Some(destination)) => destination,
            Ok(None) => return,
            Err(error) => {
                self.set_notice(format!("Couldn't open the pasted path: {error}"), cx);
                return;
            }
        };
        let crate::clipboard_path::Destination {
            folder,
            selected_file,
        } = destination;
        // Retain a visible terminal when detaching from SFTP to a local path.
        if self.tab(pane).remote.is_some() {
            if self.tab(pane).terminal.is_some() {
                self.unsync_ssh_browser(pane, cx);
                let tab = self.tab_mut(pane);
                tab.remote = None;
                tab.history = vec![folder.clone()];
                tab.hist_pos = 0;
            } else {
                let view = self.tab(pane).view;
                let mut tab = Tab::new(folder.clone());
                tab.view = view;
                self.panes[pane].tabs.push(tab);
                self.panes[pane].active = self.panes[pane].tabs.len() - 1;
            }
        }
        if selected_file.as_ref().is_some_and(|path| {
            use std::os::macos::fs::MetadataExt;
            path.file_name()
                .is_some_and(|s| s.as_encoded_bytes().starts_with(b"."))
                || fs::metadata(path).is_ok_and(|m| m.st_flags() & libc::UF_HIDDEN != 0)
        }) {
            self.tab_mut(pane).show_hidden = true;
        }
        if selected_file.is_some() && self.tab(pane).entry_filter == EntryFilter::Folders {
            self.tab_mut(pane).set_entry_filter(EntryFilter::All);
        }
        self.context_menu = None;
        self.sort_menu = None;
        self.hovered = None;
        self.drag_candidate = None;
        self.marquee = None;
        self.scroll_drag = None;
        self.hbar_drag = None;
        if self.tab(pane).current_dir == folder {
            self.load_dir_in(pane, folder, cx);
        } else {
            self.navigate_in(pane, folder, cx);
        }
        if let Some(file) = selected_file {
            self.reveal_in_pane(pane, file.clone(), cx);
        } else {
            self.tab(pane)
                .scroll_handle
                .scroll_to_item(0, ScrollStrategy::Top);
        }
        self.save_session(cx);
        cx.notify();
    }

    fn set_entry_filter(&mut self, pane: usize, filter: EntryFilter, cx: &mut Context<Self>) {
        self.active_pane = pane;
        if self.tab(pane).entry_filter == filter {
            cx.notify();
            return;
        }
        self.tab_mut(pane).set_entry_filter(filter);
        if self.search_in_pane(pane) { self.refresh_file_search(cx); }
        self.rename = None;
        self.context_menu = None;
        self.sort_menu = None;
        self.marquee = None;
        self.drag_candidate = None;
        self.hovered = None;
        self.preview_page = 0;
        self.save_session(cx);
        self.prewarm_icons(cx);
        cx.notify();
    }

    pub(super) fn render_entry_filter(&self, pane: usize, cx: &Context<Self>) -> AnyElement {
        let t = theme();
        let tab = self.tab(pane);
        let filtered = tab.entry_filter != EntryFilter::All || self.projects.sidebar().file_filter.active();
        let mut buttons = Vec::new();
        for (index, filter) in [EntryFilter::All, EntryFilter::Folders, EntryFilter::Files]
            .into_iter()
            .enumerate()
        {
            let selected = tab.entry_filter == filter;
            buttons.push(
                div()
                    .id(("entry-filter", pane * 3 + index))
                    .flex_none()
                    .h(px(20.0))
                    .px_2()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if selected { t.accent } else { t.text_muted }))
                    .when(selected, |s| s.bg(rgb(t.bg)).shadow_sm())
                    .hover(|s| s.bg(rgb(t.hover)))
                    .child(filter.label())
                    .tooltip(tip(format!(
                        "Show {} in this tab",
                        filter.description().to_lowercase()
                    )))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_entry_filter(pane, filter, cx);
                    }))
                    .into_any_element(),
            );
        }
        div()
            .id(("visibility-row",pane))
            .flex_none()
            .h(px(30.0))
            .min_w_0().overflow_x_scroll().whitespace_nowrap()
            .px_2()
            .flex()
            .items_center()
            .gap(px(6.))
            .border_b_1()
            .border_color(rgb(if filtered { t.accent } else { t.border }))
            .bg(rgb(if filtered { filter_tint(t) } else { t.sidebar }))
            .text_size(px(UI_SMALL_FONT_SIZE))
            .text_color(rgb(t.text_muted))
            .child({
                let show = div().flex_none().flex().items_center().gap(px(6.))
                    .child(self.filterbar_label(filterbar_order::Group::Show,pane,cx))
                    .child(div()
                    .flex_none().flex()
                    .p(px(1.0))
                    .rounded_lg()
                    .bg(rgb(t.surface))
                    .children(buttons)).into_any_element();
                let mut show = Some(show);
                let mut groups = div().flex_none().flex().items_center().gap(px(10.));
                for (index, group) in prefs().filterbar_order.into_iter().enumerate() {
                    if index > 0 {
                        groups = groups.child(div().flex_none().w(px(1.)).h(px(16.)).bg(rgb(t.border_strong)));
                    }
                    let content = match group {
                        filterbar_order::Group::Show => show.take().unwrap(),
                        filterbar_order::Group::Filter => self.render_project_file_filter(pane,cx),
                        filterbar_order::Group::Mark => self.render_version_mark(pane,cx),
                    };
                    groups = groups.child(self.filterbar_group(group,pane,content,cx));
                }
                groups
            })
            .when(tab.remote.is_some(), |d| d.child(
                toolbar_icons::toolbar_button("reload-folder", pane, Icon::Reload, false, true, "Reload SSH folder · ⌘R")
                    .w(px(24.)).h(px(22.))
                    .relative().children(ui_checks::probe("ssh-reload-control"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.active_pane = pane;
                        this.run_key_action(KeyAction::Refresh, window, cx);
                    })),
            ))
            .child(div().flex_1().min_w_0())
            .child(div().id(("time-tracking",pane)).h(px(22.)).w(px(26.)).flex().items_center().justify_center().rounded_md().cursor_pointer()
                .hover(|d|d.bg(rgb(t.hover)))
                .child(ui_icon(Icon::Stopwatch,16.,rgb(if time_tracking_ui::enabled(self.projects.active,cx) {0x239b56} else {t.text_muted})))
                .tooltip(tip(if time_tracking_ui::enabled(self.projects.active,cx) {"Time Tracking is enabled for this project"} else {"Add Time Tracking to this project"}))
                .on_click(cx.listener(|this,_:&ClickEvent,window,cx|{
                    if let Err(e)=time_tracking_ui::show(this.projects.active,window,cx){this.set_notice(e,cx);}
                })))
            .when(tab.remote.is_none(), |d| d.child(
                div().id(("inspect-storage", pane)).h(px(22.)).px(px(6.)).flex().items_center().gap(px(6.)).rounded_md().cursor_pointer()
                    .hover(|s| s.bg(rgb(t.hover))).tooltip(tip("Disk Usage…"))
                    .child(ui_icon(Icon::Storage, 16., rgb(t.text_muted)))
                    .when(self.pane_width(pane) > 700., |d| d.child("Disk Usage"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.inspect_folder(pane, this.tab(pane).current_dir.clone(), window, cx);
                    }))
            ))
            .into_any_element()
    }

    pub(super) fn capture_layout(&self) -> Layout {
        capture_panes_layout(&self.panes, self.active_pane, self.split_ratio, None, None)
    }

    pub(super) fn apply_layout(&mut self, layout: &Layout) -> bool {
        let Some(layout) = layout.available() else {
            return false;
        };
        self.panes = layout
            .panes
            .iter()
            .map(|pane| Pane {
                active: pane.active,
                tabs: pane
                    .tabs
                    .iter()
                    .map(|saved| {
                        let mut tab = Tab::at_network_location(saved.path.clone(),None,saved.network.clone());
                        tab.view = view_mode_from_key(&saved.view).unwrap_or(ViewMode::List);
                        // Only a matching folder view can enable the optional date column.
                        tab.sort_key = sort_key_from_name(&saved.sort)
                            .filter(|key| *key != SortKey::ContentModified)
                            .unwrap_or(SortKey::None);
                        tab.sort_asc = saved.ascending;
                        tab.entry_filter = saved.filter;
                        tab.show_hidden = saved.show_hidden;
                        sort_entries(&mut tab.entries, tab.sort_key, tab.sort_asc);
                        tab.recompute_results();
                        tab
                    })
                    .collect(),
            })
            .collect();
        self.active_pane = layout.active_pane;
        self.split_ratio = layout.split_ratio;
        self.split_epoch += 1;
        self.collapse_anim = None;
        self.divider_drag = None;
        self.context_menu = None;
        self.sidebar_menu = None;
        self.sort_menu = None;
        self.rename = None;
        self.marquee = None;
        self.drag_candidate = None;
        self.hovered = None;
        self.scroll_drag = None;
        self.resize = None;
        self.hbar_drag = None;
        self.preview_page = 0;
        self.cloud_sync_gen += 1;
        self.apply_all_folder_views();
        true
    }

    pub(super) fn open_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        self.new_text_file = None;
        self.project_rename = None;
        self.project_seed = None;
        self.project_name_editor.reset("", false);
        self.project_dialog = Some(String::new());
        self.project_dialog_error = self.project_load_error.clone();
        self.context_menu = None;
        self.sidebar_menu = None;
        cx.notify();
    }

    pub(super) fn open_seeded_project(&mut self, seed: ProjectSeed, window: &mut Window, cx: &mut Context<Self>) {
        self.open_project_dialog(window, cx);
        self.project_seed = Some(seed);
    }

    pub(super) fn move_project(&mut self, id: u64, parent: Option<u64>, cx: &mut Context<Self>) {
        self.observe_project_library(cx);
        let mut library = self.projects.clone();
        let result = library.move_project(id, parent).and_then(|changed| {
            if changed { self.persist_library(library, cx)?; }
            Ok(())
        });
        if let Err(error) = result { self.set_notice(error, cx); }
        else { self.expand_parent(id, cx); }
        cx.notify();
    }

    fn expand_parent(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(parent) = self.projects.items.iter().find(|p| p.id == id).and_then(|p| p.parent) {
            let key = format!("PROJECT-{parent}");
            if self.collapsed_sections.contains(&key) { self.toggle_section(key, cx); }
        }
    }

    pub(super) fn open_project_rename(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.projects.items.iter().find(|p| p.id == id).map(|p| p.name.clone()) else { return; };
        self.open_project_dialog(window, cx);
        self.project_dialog = Some(name.clone());
        self.project_rename = Some((id, name));
        self.project_name_editor.reset(self.project_dialog.as_deref().unwrap_or_default(), true);
    }

    pub(super) fn persist_library(&mut self, candidate: Library, cx: &mut Context<Self>) -> Result<(), String> {
        if let Some(error) = &self.project_load_error {
            return Err(error.clone());
        }
        let path = config_file("projects.json").ok_or("Cannot find the settings folder.")?;
        candidate
            .save(&path)
            .map_err(|error| format!("Couldn't save the project: {error}"))?;
        cx.set_global(ProjectLibraryGlobal(candidate.clone(), None));
        self.projects = candidate;
        Ok(())
    }

    fn save_project(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.project_dialog.clone() else {
            return;
        };
        self.observe_project_library(cx);
        if let Some((id, original)) = self.project_rename.clone() {
            let mut library = self.projects.clone();
            let result = if library.items.iter().any(|p| p.id == id && p.name == original) {
                library.set_name(id, &name).and_then(|_| self.persist_library(library, cx))
            } else {
                Err("This project changed or was removed. Reopen Rename to try again.".into())
            };
            match result {
                Ok(()) => {
                    self.project_dialog = None;
                    self.project_rename = None;
                    self.project_dialog_error = None;
                }
                Err(error) => self.project_dialog_error = Some(error),
            }
            cx.notify();
            return;
        }
        let layout = self.capture_layout();
        let mut library = self.projects.clone();
        library.remember_layout(layout.clone());
        let result = match self.project_seed {
            Some(ProjectSeed::Copy(source)) => library.generate(source, &name, home_layout()),
            Some(ProjectSeed::Child(parent)) => library.create_at(&name, home_layout(), Some(parent)),
            None => library.create(&name, layout),
        }.and_then(|id| {
            if self.project_seed.is_none() {
                library.sidebar_for_mut(Some(id)).unwrap().todoist_create_request = Some(todoist::request_id());
            }
            let available = library.items.iter().find(|p| p.id == id)
                .and_then(|p| p.layout.available())
                .ok_or("This project's folders are unavailable.")?;
            let old = library.active;
            library.active = Some(id);
            self.persist_library(library, cx)?;
            self.apply_project_switch(old, &available, cx);
            time_tracking_ui::activity(Some(id), cx);
            Ok(())
        });
        match result {
            Ok(()) => {
                self.project_dialog = None;
                self.project_dialog_error = None;
                self.collapsed_sections.remove("PROJECTS");
                for title in ["FOLDERS", "FILES"] { self.collapsed_sections.remove(title); }
                if self.project_seed.take().is_none() { self.open_todoist(cx); }
                cx.notify();
            }
            Err(error) => {
                self.project_dialog_error = Some(error);
                cx.notify();
            }
        }
    }

    pub(super) fn switch_project(&mut self, id: Option<u64>, cx: &mut Context<Self>) -> Result<(), String> {
        self.sidebar_menu = None;
        if self.projects.active == id {
            if let Some(id) = id { self.expand_parent(id, cx); }
            cx.notify();
            return Ok(());
        }
        let mut library = self.projects.clone();
        library.remember_layout(self.capture_layout());
        let layout = match id {
            Some(id) => library
                .items
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.layout.clone())
                .ok_or("Project not found")?,
            None => library
                .personal_layout
                .clone()
                .unwrap_or_else(|| self.capture_layout()),
        };
        let available = layout
            .available()
            .ok_or("This project's folders are unavailable. Reconnect the drive and try again.")?;
        let old = self.projects.active;
        library.active = id;
        // Persist the outgoing layout and destination together before switching.
        self.persist_library(library, cx)?;
        self.apply_project_switch(old, &available, cx);
        time_tracking_ui::activity(id, cx);
        Ok(())
    }

    pub(super) fn apply_project_switch(&mut self, old: Option<u64>, available: &Layout, cx: &mut Context<Self>) {
        self.confirm_delete = None;
        self.permanent_delete = None;
        self.delete_generation = self.delete_generation.wrapping_add(1);
        let id = self.projects.active;
        if let Some(id) = id { self.expand_parent(id, cx); }
        self.clear_file_drag(cx);
        self.park_search(cx);
        self.activate_project_sidebar(cx);
        self.server_dialog = None;
        self.ssh_ask = false;
        let current = ProjectSession {
            panes: std::mem::take(&mut self.panes),
            active_pane: self.active_pane,
            split_ratio: self.split_ratio,
        };
        self.project_sessions.insert(old, current);
        self.apply_layout(available);
        if let Some(live) = self.project_sessions.remove(&id) {
            self.panes = live.panes;
            self.active_pane = live.active_pane;
            self.split_ratio = live.split_ratio;
        }
        self.terminal_resize = None;
        for pane in 0..self.panes.len() {
            self.reload_pane(pane, cx);
            self.sync_terminal_directory(pane);
        }
        self.saved_session = self.session_string();
        cx.notify();
    }

    /// Explicit Close applies to all browser windows. Closing a window's last
    /// tab only drops that window's session; other windows retain their tabs.
    pub(super) fn close_open_project(&mut self, id: Option<u64>, all_windows: bool, cx: &mut Context<Self>) {
        if !self.project_is_open(id, cx) { return; }
        self.sidebar_menu = None;
        let old = self.projects.active;
        let mut library = self.projects.clone();
        let home = home_layout();
        if old == id {
            library.remember_layout(self.capture_layout());
            let open = self.active_project_chips(cx);
            let index = open.iter().position(|(project, _)| *project == id).unwrap_or(0);
            library.active = open.iter().cycle().skip(index + 1).take(open.len())
                .find(|(project, _)| *project != id).map(|(project, _)| *project).unwrap_or(None);
            // With no remaining project, start a fresh Personal/Home tab.
            if library.active.is_none() && !open.iter().any(|(project, _)| project.is_none() && *project != id) {
                library.personal_layout = Some(home.clone());
            }
        }
        // Persist before dropping any tabs/PTYs, so a failed save leaves them intact.
        if let Err(error) = self.persist_library(library, cx) {
            self.set_notice(error, cx);
            return;
        }
        self.finish_project_close(id, old, true, &home, cx);
        let own = cx.entity_id();
        for browser in quit_guard::browsers(cx) {
            if browser.entity_id() == own { continue; }
            browser.update(cx, |browser, cx| {
                let old = browser.projects.active;
                browser.projects = cx.global::<ProjectLibraryGlobal>().0.clone();
                browser.finish_project_close(id, old, all_windows, &home, cx);
            });
        }
    }

    fn finish_project_close(&mut self, closed: Option<u64>, old: Option<u64>, drop_session: bool, home: &Layout, cx: &mut Context<Self>) {
        let active = self.projects.active;
        if old != active {
            let layout = active.and_then(|id| self.projects.items.iter().find(|p| p.id == id).map(|p| p.layout.clone()))
                .or_else(|| self.projects.personal_layout.clone()).and_then(|layout| layout.available())
                .unwrap_or_else(|| home.clone());
            self.apply_project_switch(old, &layout, cx);
        } else if active == closed && drop_session {
            self.clear_file_drag(cx);
            self.close_palette(cx);
            self.apply_layout(home);
            self.terminal_resize = None;
            self.reload_pane(0, cx);
        }
        if drop_session { self.project_sessions.remove(&closed); }
        self.saved_session = self.session_string();
        self.publish_project_activity(cx);
        cx.notify();
    }

    pub(super) fn restore_project(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Err(error) = self.switch_project(Some(id), cx) {
            self.set_notice(error, cx);
        }
    }

    fn restore_personal(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.switch_project(None, cx) {
            self.set_notice(error, cx);
        }
    }

    pub(super) fn confirm_project_removal(&mut self, id: u64, cx: &mut Context<Self>) {
        self.sidebar_menu = None;
        self.observe_project_library(cx);
        if self.projects.has_children(id) {
            self.set_notice("Move the subprojects before removing this project.".into(), cx);
            return;
        }
        let Some(project) = self.projects.items.iter().find(|p| p.id == id) else { return };
        let parent = project.parent;
        let label = self.projects.label(project);
        let title = format!("Permanently remove “{label}”?");
        self.project_prompt(cx, move |alert| {
            alert.setAlertStyle(objc2_app_kit::NSAlertStyle::Critical);
            if let Some(icon) = removal_warning_icon() {
                // NSAlert requires a non-nil image and retains it for the dialog.
                unsafe { alert.setIcon(Some(&icon)); }
            }
            alert.setMessageText(&NSString::from_str(&title));
            alert.setInformativeText(&NSString::from_str(
                "This cannot be undone. Schnauz will remove this project’s favourites, saved tabs, folder views and settings. Open terminals and SSH sessions in this project may close.\n\nYour files and folders will stay on disk."
            ));
            let cancel = alert.addButtonWithTitle(&NSString::from_str("Cancel"));
            cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
            let remove = alert.addButtonWithTitle(&NSString::from_str("Remove Project"));
            remove.setHasDestructiveAction(true);
            remove.setKeyEquivalent(&NSString::from_str(""));
        }, move |this, response, cx| {
            if response != objc2_app_kit::NSAlertSecondButtonReturn { return; }
            this.observe_project_library(cx);
            // Revalidate the exact project and its family after the modal loop.
            if this.projects.has_children(id) || !this.projects.items.iter().any(|p|
                p.id == id && p.parent == parent && this.projects.label(p) == label
            ) {
                this.set_notice("The project changed. Review it before trying again.".into(), cx);
                return;
            }
            this.remove_confirmed_project(id, cx);
        });
    }

    fn remove_confirmed_project(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.projects.active == Some(id) {
            if let Err(error) = self.switch_project(None, cx) {
                self.set_notice(error, cx);
                return;
            }
        }
        let mut library = self.projects.clone();
        library.items.retain(|project| project.id != id);
        match self.persist_library(library, cx) {
            Ok(()) => {
                let key = format!("PROJECT-{id}");
                if self.collapsed_sections.contains(&key) { self.toggle_section(key, cx); }
                self.project_sessions.remove(&Some(id));
                self.folder_views.borrow_mut().remove_project(id);
                self.schedule_view_save(cx);
                cx.notify();
            }
            Err(error) => self.set_notice(error, cx),
        }
    }

    pub(super) fn handle_project_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "escape" => { self.project_dialog = None; self.project_name_editor.dragging = false; cx.notify(); }
            "enter" => self.save_project(cx),
            _ => {
                if let Some(name) = self.project_dialog.as_mut() {
                    self.project_name_editor.key(name, &ev.keystroke, cx);
                    cx.notify();
                }
            }
        }
        cx.stop_propagation();
    }

    pub(super) fn toggle_schnauz_split(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.sidebar_menu = None;
        self.sort_menu = None;
        self.rename = None;
        self.resize = None;
        self.scroll_drag = None;
        self.hbar_drag = None;
        self.preview_page = 0;
        if self.panes.len() == 1 {
            let source=self.active_tab();
            let mut tab=Tab::at_network_location(source.current_dir.clone(),source.remote.clone(),source.network.clone());
            tab.network_connected=source.network_connected;
            let mut pane = Pane{tabs:vec![tab],active:0};
            pane.tabs[0].remote = self.active_tab().remote.clone();
            pane.tabs[0].view = self.active_tab().view;
            pane.tabs[0].entry_filter = self.active_tab().entry_filter;
            pane.tabs[0].show_hidden = self.active_tab().show_hidden;
            pane.tabs[0].sort_key = self.active_tab().sort_key;
            pane.tabs[0].sort_asc = self.active_tab().sort_asc;
            self.panes.push(pane);
            self.active_pane = 1;
            self.split_ratio = 0.5;
            self.reload_pane(1, cx);
        } else {
            let right = self.panes.remove(1);
            let offset = self.panes[0].tabs.len();
            if self.active_pane == 1 {
                self.panes[0].active = offset + right.active;
            }
            self.panes[0].tabs.extend(right.tabs);
            self.active_pane = 0;
        }
        self.split_epoch += 1;
        self.collapse_anim = None;
        self.divider_drag = None;
        self.hovered = None;
        self.marquee = None;
        self.save_session(cx);
        cx.notify();
    }

    pub(super) fn render_schnauz_toolbar(&self, cx: &Context<Self>) -> AnyElement {
        let t = theme();
        let first =
            div()
                .flex()
                .items_start()
                .gap_2()
                .h(px(34.))
                .flex_none()
                .w_full()
                .pl(px(88.))
                .pr_4()
                .child(
                    div()
                        .w(px(132.))
                        .h(px(30.))
                        .flex_none()
                        .flex()
                        .items_start()
                        .gap_1()
                        .child(
                            div()
                                .relative()
                                .mt_1()
                                .text_size(px(14.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .children(ui_checks::probe("schnauz-title"))
                                .child("Schnauz"),
                        )
                        .child(self.render_search_mascot(cx))
                        .child(
                            div()
                                .id("schnauz-version")
                                .mt_2()
                                .text_size(px(9.))
                                .text_color(Theme::alpha(t.text, 0x99))
                                .tooltip(tip(format!("Schnauz {}", env!("CARGO_PKG_VERSION"))))
                                .child(env!("CARGO_PKG_VERSION")),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .mt_1()
                        .child(self.render_file_search(cx)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .mt_1()
                        .child(
                            schnauz_button(
                                "schnauz-split",
                                if self.panes.len() > 1 {
                                    "Join panes"
                                } else {
                                    "Split view"
                                },
                                false,
                            )
                            .tooltip(tip("Split or join panes · ⌘⇧D"))
                            .on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| this.toggle_schnauz_split(cx),
                            )),
                        )
                        .child(
                            schnauz_button(
                                "schnauz-terminal",
                                "Terminal",
                                self.active_tab().terminal_open,
                            )
                            .tooltip(tip("Open a full terminal in this folder"))
                            .on_click(cx.listener(
                                |this, _: &ClickEvent, window, cx| this.toggle_terminal(window, cx),
                            )),
                        )
                        .child(
                            schnauz_button("schnauz-preview", "Preview", prefs().preview)
                                .tooltip(tip("Show or hide the preview panel · ⌘⇧I"))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.show_file_preview(cx)
                                })),
                        )
                        .when(cx.global::<todoist::Global>().account.is_some(), |d| {
                            d.child(
                                schnauz_button(
                                    "schnauz-todoist",
                                    if todoist_window::is_floating(cx) {
                                        "Show Floating Tasks"
                                    } else {
                                        "Todoist"
                                    },
                                    self.todoist.open,
                                )
                                .tooltip(tip("Todoist tasks for the current project"))
                                .on_click(cx.listener(
                                    |this, _: &ClickEvent, _, cx| {
                                        if this.todoist.open {
                                            this.todoist.open = false;
                                            todoist_window::visibility_changed(cx);
                                            cx.notify();
                                        } else {
                                            this.open_todoist(cx);
                                        }
                                    },
                                )),
                            )
                        })
                        .when(todoist_window::is_floating(cx), |d| {
                            d.child(
                                schnauz_button("todoist-dock-here", "Dock Here", false)
                                    .tooltip(tip("Dock Todoist in this browser window"))
                                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                        let browser = cx.weak_entity();
                                        cx.defer(move |cx| todoist_window::dock_here(browser, cx));
                                    })),
                            )
                        }),
                );
        div()
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .w_full()
            .h(px(BROWSER_HEADER_H))
            .pt_1()
            .bg(rgb(t.sidebar))
            .border_b_1()
            .border_color(rgb(t.border))
            .child(first)
            .child(div().relative().flex_none().h(px(1.)).mx_4().mt(px(1.))
                .bg(Theme::alpha(t.border,0x80))
                .children(ui_checks::probe("project-row-divider")))
            .child(
                div().relative().flex_none().flex().flex_col().w_full().py(px(8.))
                    .bg(rgb(t.selected))
                    .when(prefs().sidebar_collapsed, |d| d.px(px(32.)))
                    .child(self.render_active_projects(cx))
                    .when(prefs().sidebar_collapsed, |d| d.child(
                        div().id("sidebar-reopen").absolute().left(px(6.)).top(px(4.))
                            .size(px(24.)).flex().items_center().justify_center()
                            .rounded_md().bg(rgb(t.surface)).border_1().border_color(rgb(t.border))
                            .cursor_pointer().hover(|d| d.bg(rgb(t.hover)))
                            .tooltip(tip("Show sidebar"))
                            .child(ui_icon(Icon::Sidebar, 16., rgb(t.text)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                let mut np = prefs();
                                np.sidebar_collapsed = false;
                                apply_prefs(np, cx);
                                cx.notify();
                            }))
                    )),
            )
            .into_any_element()
    }

    pub(super) fn active_project_chips(&self, cx: &App) -> Vec<(Option<u64>, String)> {
        std::iter::once((None, "Personal".to_string()))
            .chain(
                self.projects
                    .items
                    .iter()
                    .map(|p| (Some(p.id), self.projects.label(p))),
            )
            .filter(|(id, _)| self.project_is_open(*id, cx))
            .collect()
    }

    fn strip_directions(scroll: &ScrollHandle) -> (bool, bool) {
        let left = -scroll.offset().x;
        (left > px(0.5), scroll.max_offset().width - left > px(0.5))
    }

    fn project_arrow(&self, right: bool, enabled: bool, cx: &Context<Self>) -> AnyElement {
        div()
            .id(if right { "projects-right" } else { "projects-left" })
            .absolute().top(px(-3.))
            .when(right, |d| d.right(px(2.)))
            .when(!right, |d| d.left(px(2.)))
            .size(px(23.)).rounded_md().flex().items_center().justify_center()
            .child(ui_icon(if right { Icon::Right } else { Icon::Left }, 17., rgb(theme().text)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(!enabled, |d| d.opacity(0.28))
            .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(rgb(theme().hover)))
                .tooltip(tip(if right { "Scroll projects right" } else { "Scroll projects left" }))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let scroll = &this.project_strip_scroll;
                    // Overlap by one maximum-width chip so no project is skipped.
                    let step = (scroll.bounds().size.width - px(180.)).max(px(1.));
                    let mut offset = scroll.offset();
                    offset.x = (offset.x + if right { -step } else { step })
                        .clamp(-scroll.max_offset().width, px(0.));
                    scroll.set_offset(offset);
                    cx.stop_propagation();
                    cx.notify();
                })))
            .into_any_element()
    }

    fn render_active_projects(&self, cx: &Context<Self>) -> AnyElement {
        let projects = self.active_project_chips(cx);
        let ids = projects.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        let stamp = (self.projects.active, ids);
        if self.project_strip_state.borrow().as_ref() != Some(&stamp) {
            if let Some(index) = projects
                .iter()
                .position(|(id, _)| *id == self.projects.active)
            {
                self.project_strip_scroll.scroll_to_item(index);
            }
            *self.project_strip_state.borrow_mut() = Some(stamp);
        }
        let count=projects.len();
        let strip = div()
            .id("active-project-strip")
            .relative()
            .flex_none()
            .w_full()
            .h(px(17.))
            .min_w_0()
            .flex()
            .items_center()
            .overflow_x_scroll()
            .track_scroll(&self.project_strip_scroll)
            .children(projects.into_iter().enumerate().map(|(index, (id, name))| {
                let current = self.projects.active == id;
                div()
                    .id(SharedString::from(format!("active-project-{id:?}")))
                    .relative()
                    .flex_none()
                    // Auto margins center a short row and collapse to zero on overflow,
                    // keeping every chip reachable through the existing scroll handle.
                    .when(index+1<count, |d|d.mr_1())
                    .when(index==0, |d|d.ml_auto())
                    .when(index+1==count, |d|d.mr_auto())
                    .h(px(17.))
                    .max_w(px(180.))
                    .px_2()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(if current { CHROME_HIGHLIGHT } else { theme().border }))
                    .bg(rgb(if current { CHROME_HIGHLIGHT } else { theme().surface }))
                    .text_color(rgb(if current { 0xffffff } else { theme().text }))
                    .text_size(px(UI_SMALL_FONT_SIZE))
                    .line_height(px(15.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(if current { CHROME_HIGHLIGHT_HOVER } else { theme().hover })))
                    .when(current, |s| {
                        s.children(ui_checks::probe("current-project-chip"))
                    })
                    .child(div().min_w_0().truncate().child(name.clone()))
                    .tooltip(tip(format!("Switch to {name}")))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.open_sidebar_menu(f32::from(event.position.x), f32::from(event.position.y),
                            SidebarTarget::ProjectStrip(id), event.modifiers.platform, cx);
                        cx.stop_propagation();
                    }))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        window.focus(&this.focus);
                        if let Some(id) = id {
                            this.restore_project(id, cx);
                        } else {
                            this.restore_personal(cx);
                        }
                    }))
                    .when_some(id, |chip, id| self.sortable_project_chip(chip, id, name, cx))
                    .into_any_element()
            }));
        // Fixed symmetric gutters keep the strip centered and prevent the
        // controls themselves from changing the overflow threshold.
        let scroll = self.project_strip_scroll.clone();
        let directions = Self::strip_directions(&scroll);
        div().relative().flex_none().w_full().h(px(17.)).px(px(27.))
            .child(strip)
            .when(directions.0 || directions.1, |d| d
                .child(self.project_arrow(false, directions.0, cx))
                .child(self.project_arrow(true, directions.1, cx)))
            .child(gpui::canvas(|_, _, _| (), move |_, _, window, _| {
                // Scroll metrics are finalized after layout, including resize
                // and trackpad scrolling. Repaint only on an edge transition.
                if Self::strip_directions(&scroll) != directions {
                    window.on_next_frame(|window, _| window.refresh());
                }
            }).absolute().size_full())
            .into_any_element()
    }

    fn sortable_project_chip(
        &self,
        chip: gpui::Stateful<gpui::Div>,
        id: u64,
        name: String,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use project_sidebar::SidebarOrder;
        let bounds = Rc::new(RefCell::new(None::<Bounds<gpui::Pixels>>));
        let paint_bounds = bounds.clone();
        let hover_bounds = bounds.clone();
        let marker = Rc::new(std::cell::Cell::new(None::<bool>));
        let paint_marker = marker.clone();
        chip
            .child(gpui::canvas(
                move |b, _, _| {
                    *paint_bounds.borrow_mut() = Some(b);
                    b
                },
                move |_, b, window, _| {
                    if let Some(after) = paint_marker.take() {
                        let x = if after { b.right() - px(2.) } else { b.left() };
                        window.paint_quad(gpui::fill(
                            Bounds::new(point(x, b.top()), size(px(2.), b.size.height)),
                            rgb(theme().text),
                        ));
                    }
                },
            ).absolute().size_full())
            .on_drag(SidebarOrder::Project(id), move |_, _, _, cx| {
                cx.new(|_| TabDragPreview { label: name.clone() })
            })
            .drag_over::<SidebarOrder>(move |style, source, window, _| {
                if let SidebarOrder::Project(from) = source {
                    if *from != id {
                        marker.set(hover_bounds.borrow().map(|b| window.mouse_position().x >= b.center().x));
                    }
                }
                style
            })
            .on_drop(cx.listener(move |this, source: &SidebarOrder, window, cx| {
                cx.stop_propagation();
                let SidebarOrder::Project(from) = source else { return; };
                if *from == id || !this.project_is_open(Some(*from), cx) || !this.project_is_open(Some(id), cx) {
                    return;
                }
                let Some(b) = *bounds.borrow() else { return; };
                this.reorder_sidebar(source, &SidebarOrder::Project(id), window.mouse_position().x >= b.center().x, cx);
            }))
    }

    fn project_fold(&self, id: u64, cx: &Context<Self>) -> AnyElement {
        let key = format!("PROJECT-{id}");
        let folded = self.collapsed_sections.contains(&key);
        let t = theme();
        div().id(("project-fold", id)).flex_none().w(px(16.)).h(px(20.))
            .flex().items_center().justify_center().rounded_sm().hover(|s| s.bg(rgb(t.selected)))
            .child(if folded { "▸" } else { "▾" })
            .tooltip(tip(if folded { "Show subprojects" } else { "Hide subprojects" }))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.toggle_section(key.clone(), cx);
            }))
            .into_any_element()
    }

    pub(super) fn push_project_sidebar(
        &self,
        items: &mut Vec<AnyElement>,
        cx: &Context<Self>,
    ) {
        let t = theme();
        let add =
            div()
                .id("project-add")
                .px_1()
                .cursor_pointer()
                .text_color(rgb(t.text_muted))
                .hover(|s| s.text_color(rgb(t.accent)))
                .child("+")
                .tooltip(tip("New project"))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_project_dialog(window, cx)
                }))
                .into_any_element();
        items.push(self.section_header_el("PROJECTS", Some(add), cx));
        if self.collapsed_sections.contains("PROJECTS") {
            return;
        }
        items.push(
            div()
                .id("project-personal")
                .mx_2()
                .px_2()
                .h(px(24.))
                .rounded_md()
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .when(self.projects.active.is_none(), |s| s.bg(rgb(t.selected)))
                .text_color(rgb(if self.projects.active.is_none() {
                    t.accent
                } else {
                    t.text_muted
                }))
                .hover(|s| s.bg(rgb(t.hover)))
                .child(project_activity_dot(self.project_is_open(None, cx)))
                .child(ui_icon(Icon::Home, 15., rgb(t.text)))
                .child(div().flex_1().child("Personal"))
                .when(self.projects.has_children(projects::PERSONAL_PARENT), |row| {
                    row.child(self.project_fold(projects::PERSONAL_PARENT, cx))
                })
                .drag_over::<project_sidebar::SidebarOrder>(move |style, source, _, _| {
                    if matches!(source, project_sidebar::SidebarOrder::Project(_)) {
                        style.border_2().border_color(rgb(t.accent))
                    } else { style }
                })
                .on_drop(cx.listener(|this, source: &project_sidebar::SidebarOrder, _, cx| {
                    if let project_sidebar::SidebarOrder::Project(id) = source {
                        cx.stop_propagation();
                        this.move_project(*id, Some(projects::PERSONAL_PARENT), cx);
                    }
                }))
                .tooltip(tip("Your general browsing tabs and favourites. Drop a project here to nest it."))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.open_sidebar_menu(f32::from(event.position.x), f32::from(event.position.y),
                            SidebarTarget::Project(None), event.modifiers.platform, cx);
                        cx.stop_propagation();
                    }))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    window.focus(&this.focus);
                    this.restore_personal(cx);
                }))
                .into_any_element(),
        );
        for project in &self.projects.items {
            if project.parent.is_some_and(|id| self.collapsed_sections.contains(&format!("PROJECT-{id}"))) {
                continue;
            }
            let id = project.id;
            let active = self.projects.active == Some(id);
            let row = div()
                    .id(SharedString::from(format!("project-{id}")))
                    .mx_2()
                    .px_2()
                    .h(px(24.))
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(active, |s| s.bg(rgb(t.selected)))
                    .hover(|s| s.bg(rgb(t.hover)))
                    .text_color(rgb(if active { t.accent } else { t.text_muted }))
                    .when(project.parent.is_some(), |row| row.ml(px(26.)))
                    .child(project_activity_dot(self.project_is_open(Some(id), cx)))
                    .child(ui_icon(Icon::Project, 15., rgb(t.text)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(project.name.clone()),
                    )
                    .when(self.projects.has_children(id), |row| row.child(self.project_fold(id, cx)))
                    .tooltip(tip(format!("{}\nDrop in the middle to nest, at the edges to reorder.", self.projects.label(project))))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        window.focus(&this.focus);
                        this.restore_project(id, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            this.open_sidebar_menu(
                                f32::from(event.position.x),
                                f32::from(event.position.y),
                                SidebarTarget::Project(Some(id)),
                                event.modifiers.platform, cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .into_any_element();
            items.push(self.sortable_row(row, project_sidebar::SidebarOrder::Project(id), project.name.clone(), format!("project-order-{id}"), cx));
        }
    }

    pub(super) fn render_project_dialog(&self, cx: &Context<Self>) -> AnyElement {
        let t = theme();
        let renaming = self.project_rename.is_some();
        let source = match self.project_seed {
            Some(ProjectSeed::Child(projects::PERSONAL_PARENT)) => "Personal".into(),
            Some(ProjectSeed::Child(id)) | Some(ProjectSeed::Copy(Some(id))) =>
                self.projects.items.iter().find(|p| p.id == id).map(|p| self.projects.label(p)).unwrap_or_default(),
            _ => "Personal".into(),
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x11182766))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.project_dialog = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w(px(430.0))
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .rounded_xl()
                    .bg(rgb(t.surface))
                    .border_1()
                    .border_color(rgb(t.border))
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx: &mut App| {
                        cx.stop_propagation()
                    })
                    .child(
                        div()
                            .text_size(px(19.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(match self.project_seed {
                                Some(ProjectSeed::Copy(_)) => "Generate New",
                                Some(ProjectSeed::Child(_)) => "New subproject",
                                None if renaming => "Rename project",
                                None => "Create a project",
                            }),
                    )
                    .child(div().text_size(px(UI_FONT_SIZE)).text_color(rgb(t.text_muted)).child(
                        match self.project_seed {
                            Some(ProjectSeed::Copy(_)) => format!("Copy folder bookmarks from {source} into an independent project at the same level. Files, tabs and tasks stay with the original."),
                            Some(ProjectSeed::Child(_)) => format!("Create a project under {source} with its own favourites and tabs."),
                            None if renaming => "Choose a new name. Your favourites, tabs and linked tasks stay with this project.".to_string(),
                            None => "Your own favourites, tabs and split panes. Changes are remembered automatically.".to_string(),
                        },
                    ))
                    .child(self.render_project_name_editor(cx))
                    .children(self.project_dialog_error.as_ref().map(|error| {
                        div()
                            .text_size(px(UI_SMALL_FONT_SIZE))
                            .text_color(rgb(0xd14b57))
                            .child(error.clone())
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(UI_SMALL_FONT_SIZE))
                                    .text_color(rgb(t.text_muted))
                                    .child(if renaming { "↵ Rename    Esc Cancel" } else { "↵ Create    Esc Cancel" }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        schnauz_button("project-cancel", "Cancel", false)
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, _, cx| {
                                                    this.project_dialog = None;
                                                    cx.notify();
                                                },
                                            )),
                                    )
                                    .child(
                                        schnauz_button("project-confirm", if renaming { "Rename" } else { "Create project" }, true)
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, _, cx| {
                                                    this.save_project(cx)
                                                },
                                            )),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_schnauz_status(&self, cx: &Context<Self>) -> AnyElement {
        let t = theme();
        let tab = self.active_tab();
        let searching = self.search_in_pane(self.active_pane);
        let count = if searching { self.palette_items.len() } else if tab.is_filtered() {
            tab.find_results.len()
        } else {
            tab.entries.len()
        };
        let count_label = if searching {
            format!("{count} result{}",if count == 1 {""} else {"s"})
        } else if tab.is_filtered() {
            // Hidden items take precedence over other filters so exclusions add up.
            let hidden = if tab.show_hidden { 0 } else { tab.hidden_count };
            let filtered = tab.entries.len().saturating_sub(count + hidden);
            let mut label = format!("{count} of {} items", tab.entries.len());
            if hidden > 0 { label.push_str(&format!(" · {hidden} hidden")); }
            if filtered > 0 { label.push_str(&format!(" · {filtered} filtered")); }
            label
        } else {
            format!("{count} item{}",if count == 1 {""} else {"s"})
        };
        let label = if tab.selection.is_empty() {
            count_label
        } else {
            format!("{} selected · {count_label}", tab.selection.len())
        };
        let network_status=self.network_status.as_deref().or_else(||tab.network_loading.then_some("Loading network folder…"));
        let ssh_status = tab.remote.as_ref().and_then(|server| tab.ssh_progress.as_ref().filter(|p| p.pending()).map(|p| p.label(server)));
        let drag_status = self.file_drag.label();
        let status = self.upload_error.as_deref().map(|text| (text, true)).or_else(|| drag_status.as_deref().map(|text| (text, false))).or_else(|| network_status.map(|text|(text,false))).or_else(|| ssh_status.as_deref().map(|text| (text, false))).or_else(|| self.notice.as_deref().map(|text| (text, false)))
            .or_else(|| self.remote_error.as_deref().map(|text| (text, true)))
            .or_else(|| self.file_search.stopped.then_some(("Search stopped · Results may be incomplete", false)));
        let left = div().flex_1().min_w_0().flex().items_center().gap_3().overflow_hidden()
            .child(div().flex_none().size(px(6.)).rounded_full().bg(rgb(t.accent)))
            .child(div().id("footer-item-count").min_w_0().truncate().tooltip(tip(label.clone())).child(label))
            ;
        let transfer = self.render_transfer_status(cx);
        let middle = div().flex_1().min_w_0().flex().items_center().justify_center()
            .children(transfer.or_else(|| status.map(|(text, dismiss_remote)| {
                div().id("footer-status").flex().items_center().min_w_0().max_w_full()
                    .h(px(21.)).px_2().gap_1().rounded_md()
                    .bg(rgb(0x3478c5)).text_color(rgb(0xffffff))
                    .tooltip(tip(text.to_string()))
                    .when(network_status.is_some(), |badge| badge.relative().children(ui_checks::probe("footer-network-progress")))
                    .when(ssh_status.is_some(), |badge| badge.relative().children(ui_checks::probe("footer-ssh-progress")))
                    .child(div().min_w_0().truncate().child(text.to_string()))
                    .when(dismiss_remote, |badge| badge.child(
                        div().id("footer-remote-dismiss").flex_none().size(px(16.))
                            .flex().items_center().justify_center().rounded_sm().cursor_pointer()
                            .hover(|d| d.bg(rgba(0xffffff33))).child("×")
                            .tooltip(tip("Dismiss error"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| { if this.upload_error.take().is_none() { this.remote_error = None; } cx.notify(); }))
                    ))
            }).map(IntoElement::into_any_element)));
        let right = div().flex_1().min_w_0().flex().items_center().justify_end().gap_3()
            .child(
                div()
                    .id("schnauz-theme")
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(t.accent)))
                    .child(if t.is_light() {
                        "Light mode"
                    } else {
                        "Dark mode"
                    })
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        let next = if theme().is_light() {
                            PRESETS[1].1
                        } else {
                            PRESETS[0].1
                        };
                        apply_theme(next, cx);
                    })),
            )
            .child(
                div()
                    .id("schnauz-settings")
                    .flex_none()
                    .w(px(26.))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(t.hover)))
                    .tooltip(tip("Settings · ⌘,"))
                    .child(ui_icon(Icon::Settings, 14., rgb(t.text_muted)))
                    .on_click(|_: &ClickEvent, _, cx: &mut App| open_settings_window(cx)),
            )
            ;
        div().relative().flex_none().h(px(30.)).flex().items_center().whitespace_nowrap()
            .gap_3().px_4().overflow_hidden().bg(rgb(t.sidebar))
            .border_t_1().border_color(rgb(t.border))
            .text_size(px(11.)).text_color(rgb(t.text_muted))
            .child(left).child(middle).child(right)
            .children(ui_checks::probe("footer"))
            .into_any_element()
    }
}

/// A restrained accent wash that works with both light and dark palettes.
fn filter_tint(t: Theme) -> u32 {
    let blend = |shift: u32| {
        ((((t.sidebar >> shift) & 0xff) * 7 + ((t.accent >> shift) & 0xff)) / 8) << shift
    };
    blend(16) | blend(8) | blend(0)
}

pub(super) fn schnauz_button(
    id: &'static str,
    label: &'static str,
    accented: bool,
) -> gpui::Stateful<gpui::Div> {
    let t = theme();
    let compact = id == "schnauz-split";
    let toolbar_toggle=matches!(id,"schnauz-terminal"|"schnauz-preview"|"schnauz-todoist"|"todoist-dock-here");
    let toolbar_control=toolbar_toggle || compact;
    let accent=if toolbar_toggle {CHROME_HIGHLIGHT}else{t.accent};
    div()
        .id(id)
        .flex_none()
        .h(px(if toolbar_control {TOOLBAR_CONTROL_H}else{30.}))
        .when(toolbar_control,|d|d.relative().children(ui_checks::probe(id)))
        .px_2()
        .when(compact, |d| d.w(px(32.)).px_0())
        .rounded_lg()
        .flex()
        .items_center()
        .gap_1p5()
        .justify_center()
        .text_size(px(UI_SMALL_FONT_SIZE))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .bg(rgb(if accented { accent } else { t.surface }))
        .text_color(rgb(if accented { 0xffffff } else { t.text_muted }))
        .hover(move |s| {
            s.bg(if accented {
                if toolbar_toggle {rgb(CHROME_HIGHLIGHT_HOVER)}else{Theme::alpha(accent, 0xdd)}
            } else {
                rgb(t.hover)
            })
        })
        .children(match id {
            "schnauz-split" => Some(Icon::Split), "schnauz-terminal" => Some(Icon::Terminal),
            "schnauz-preview" => Some(Icon::Preview), "schnauz-todoist" => Some(Icon::Tasks),
            _ => None,
        }.map(|icon| ui_icon(icon, 15., rgb(if accented { 0xffffff } else { t.text_muted }))))
        .when(!compact, |d| d.child(label))
}

pub(super) fn toggle_inspector(cx: &mut App) {
    let mut next = prefs();
    next.preview = !next.preview;
    next.info = next.preview;
    apply_prefs(next, cx);
}

fn project_activity_dot(open: bool) -> AnyElement {
    div()
        .flex_none()
        .size(px(5.))
        .rounded_full()
        .when(open, |s| s.bg(rgb(0x34c759)))
        .into_any_element()
}
