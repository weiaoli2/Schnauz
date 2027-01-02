//! A search owns a temporary tab. Only the focused search uses the window's
//! editor and keyboard state. Background scans keep their original cancel token.
use super::*;

pub(super) struct Parked {
    pub query: String,
    cursor: usize,
    anchor: Option<usize>,
    pub(super) selected: usize,
    pub items: Vec<PaletteItem>,
    pub state: search_ui::State,
}

impl Schnauz {
    pub(super) fn start_result_tab(&mut self) {
        let source = self.active_tab();
        if self.query.trim().is_empty() || source.result_tab || source.remote.is_some() {
            return;
        }
        let mut tab =
            Tab::at_network_location(source.current_dir.clone(), None, source.network.clone());
        tab.network_connected = source.network_connected;
        tab.show_hidden = source.show_hidden;
        tab.entry_filter = source.entry_filter;
        tab.project_file_filter = source.project_file_filter.clone();
        tab.result_tab = true;
        tab.listing_dirty = false;
        let pane = self.pane_mut(self.active_pane);
        pane.active += 1;
        pane.tabs.insert(pane.active, tab);
    }

    pub(super) fn park_search(&mut self, cx: &mut Context<Self>) {
        if !self.palette_open {
            return;
        }
        let owner = self.file_search.owner;
        if !self
            .panes
            .iter()
            .flat_map(|p| &p.tabs)
            .any(|t| t.id == owner && t.result_tab)
        {
            self.close_palette(cx);
            return;
        }
        self.remember_file_search(cx);
        self.file_search.dragging = false;
        let saved = Parked {
            query: std::mem::take(&mut self.query),
            cursor: std::mem::take(&mut self.query_cursor),
            anchor: self.query_anchor.take(),
            selected: std::mem::take(&mut self.selected),
            items: std::mem::take(&mut self.palette_items),
            state: std::mem::take(&mut self.file_search),
        };
        self.palette_open = false;
        self.search_gen = self.search_gen.wrapping_add(1);
        if let Some(tab) = self.find_tab_mut(owner) {
            tab.parked_search = Some(Box::new(saved));
        }
    }

    pub(super) fn sync_search_tab(&mut self, cx: &mut Context<Self>) {
        if self.palette_open && self.file_search.owner != self.active_tab().id {
            self.park_search(cx);
        }
        let pane = self.active_pane;
        if let Some(saved) = self.tab_mut(pane).parked_search.take() {
            self.file_search = saved.state;
            self.query = saved.query;
            self.query_cursor = saved.cursor;
            self.query_anchor = saved.anchor;
            self.selected = saved.selected;
            self.palette_items = saved.items;
            self.palette_open = true;
            self.search_gen = self.search_gen.wrapping_add(1);
            self.file_search.pane = pane;
            self.file_search.tab = self.pane(pane).active;
            self.file_search.editing = false;
            let done = !self.file_search.busy;
            self.restore_search_selection(done, cx);
            if let Some(path) = self.tab(pane).anchor.clone() {
                self.focus_entry(pane, path, cx);
            }
        }
        if self.palette_open {
            self.file_search.pane = pane;
            self.file_search.tab = self.pane(pane).active;
        }
    }

    pub(super) fn dismiss_search(&mut self, cx: &mut Context<Self>) {
        let pane = self.file_search.pane;
        let index = self.file_search.tab;
        let remove = self.tab(pane).result_tab
            && self.tab(pane).terminal.is_none()
            && self.pane(pane).tabs.len() > 1;
        self.close_palette(cx);
        if remove {
            self.close_tab(pane, index, cx);
        }
    }

    pub(super) fn open_result_folder(
        &mut self,
        dir: PathBuf,
        reveal: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.file_search.pane;
        let source = self.tab(pane);
        let mut tab = Tab::at_network_location(
            dir.clone(),
            None,
            source.network.as_ref().and_then(|n| n.at_path(&dir)),
        );
        tab.network_connected = source.network_connected;
        tab.show_hidden = source.show_hidden;
        tab.pending_reveal = reveal;
        tab.return_to_search = Some(source.id);
        self.park_search(cx);
        self.pending_click_rename = None;
        self.rename = None;
        let p = self.pane_mut(pane);
        p.active += 1;
        p.tabs.insert(p.active, tab);
        self.active_pane = pane;
        self.apply_folder_view(pane, false);
        self.reload_pane(pane, cx);
        cx.notify();
    }

    // Only center a hit once the sorted listing exists, including when a user
    // switches away before the background read finishes.
    pub(super) fn finish_result_reveal(&mut self, cx: &mut Context<Self>) {
        let pane = self.active_pane;
        let tab = self.tab(pane);
        if tab.local_loading || tab.listing_dirty || tab.listing_error.is_some() {
            return;
        }
        if let Some(path) = self.tab_mut(pane).pending_reveal.take() {
            if self.tab(pane).anchor.is_some() {
                return;
            }
            if self.display_paths(pane).contains(&path) {
                self.reveal_in_pane(pane, path, cx);
            } else {
                self.set_notice(
                    "The search result is no longer visible in this folder.".into(),
                    cx,
                );
            }
        }
    }
}
