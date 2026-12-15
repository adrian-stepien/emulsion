//! AppKit menu ownership stays on the main thread. Every action uses the same
//! safety checks and dialogs as its in-window counterpart.
use super::*;
use muda::{
    Menu, MenuEvent, MenuItem, PredefinedMenuItem as System, Submenu,
    accelerator::{Accelerator, CMD_OR_CTRL, Code, Modifiers},
};
use std::sync::mpsc;

pub struct Native {
    _menu: Menu,
    recent: Submenu,
    paths: Vec<PathBuf>,
    actions: mpsc::Receiver<String>,
    file_items: Vec<MenuItem>,
    enabled: bool,
}

impl Native {
    pub fn new(ctx: &egui::Context) -> muda::Result<Self> {
        let (tx, actions) = mpsc::channel();
        let ctx = ctx.clone();
        let menu = Menu::new();
        let app = Submenu::new("Emulsion", true);
        let item = |id: &str, name: &str, key: Option<Code>, shift: bool| {
            let mods = if shift {
                CMD_OR_CTRL | Modifiers::SHIFT
            } else {
                CMD_OR_CTRL
            };
            MenuItem::with_id(id, name, true, key.map(|k| Accelerator::new(mods, k)))
        };
        app.append_items(&[
            &item("about", "About Emulsion", None, false),
            &System::separator(),
            &System::services(None),
            &System::separator(),
            &System::hide(None),
            &System::hide_others(None),
            &System::show_all(None),
            &System::separator(),
            &item("quit", "Quit Emulsion", Some(Code::KeyQ), false),
        ])?;
        let file = Submenu::new("File", true);
        let recent = Submenu::new("Recent Rolls", false);
        let file_items = vec![
            item("open", "Open Scans…", Some(Code::KeyO), false),
            item("folder", "Open Roll…", Some(Code::KeyO), true),
            item("sample", "Open Sample Scan", None, false),
            item("setup", "Roll Setup…", None, false),
            item("close", "Close Review", Some(Code::KeyW), false),
        ];
        file.append_items(&[
            &file_items[3],
            &System::separator(),
            &file_items[0],
            &file_items[1],
            &recent,
            &file_items[2],
            &System::separator(),
            &file_items[4],
        ])?;
        let edit = Submenu::new("Edit", true);
        edit.append_items(&[
            &System::cut(None),
            &System::copy(None),
            &System::paste(None),
            &System::select_all(None),
        ])?;
        let view = Submenu::new("View", true);
        view.append_items(&[
            &item("info", "Scan Information", Some(Code::KeyI), false),
            &item("summary", "Roll Summary", Some(Code::KeyR), true),
            &item("repairs", "Toggle ICE Repairs", Some(Code::KeyD), true),
        ])?;
        let window = Submenu::new("Window", true);
        window.append_items(&[&System::minimize(None), &System::maximize(None)])?;
        let help = Submenu::new("Help", true);
        help.append(&item("diagnostics", "Export Diagnostics…", None, false))?;
        menu.append_items(&[&app, &file, &edit, &view, &window, &help])?;
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let _ = tx.send(event.id.0);
            ctx.request_repaint();
        }));
        menu.init_for_nsapp();
        window.set_as_windows_menu_for_nsapp();
        Ok(Self {
            _menu: menu,
            recent,
            paths: vec![],
            actions,
            file_items,
            enabled: true,
        })
    }
    pub fn next(&mut self, paths: &[PathBuf], enabled: bool, review: bool) -> Option<String> {
        if self.paths != paths {
            while self.recent.remove_at(0).is_some() {}
            for (i, p) in paths.iter().enumerate() {
                let _ = self.recent.append(&MenuItem::with_id(
                    format!("recent{i}"),
                    file_name(p),
                    true,
                    None,
                ));
            }
            self.paths = paths.to_vec();
            self.recent.set_enabled(enabled && !paths.is_empty());
        }
        if self.enabled != enabled {
            self.enabled = enabled;
            for item in &self.file_items[..4] {
                item.set_enabled(enabled);
            }
            self.recent.set_enabled(enabled && !paths.is_empty());
        }
        let close = &self.file_items[4];
        if close.is_enabled() != (enabled && review) {
            close.set_enabled(enabled && review);
        }
        self.actions.try_recv().ok()
    }
}
