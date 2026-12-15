use crate::scanner::{ScanNaming, next_master};
use anyhow::Result;
use eframe::egui;
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
};

pub struct NextOutput {
    requests: Sender<(u64, ScanNaming)>,
    results: Receiver<(u64, Result<PathBuf>)>,
    naming: Option<ScanNaming>,
    revision: u64,
    resolved: Option<Result<PathBuf>>,
    focused: bool,
}

impl NextOutput {
    pub fn start(context: egui::Context) -> Self {
        let (requests, pending) = mpsc::channel::<(u64, ScanNaming)>();
        let (completed, results) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(request) = pending.recv() {
                let (revision, naming) = pending.try_iter().last().unwrap_or(request);
                if completed.send((revision, next_master(&naming))).is_err() {
                    break;
                }
                context.request_repaint();
            }
        });
        Self {
            requests,
            results,
            naming: None,
            revision: 0,
            resolved: None,
            focused: false,
        }
    }

    pub fn read(&mut self, naming: Option<ScanNaming>, focused: bool) -> Option<&Result<PathBuf>> {
        let regained_focus = focused && !self.focused;
        self.focused = focused;
        if self.naming != naming || regained_focus {
            self.revision += 1;
            self.resolved = None;
            if let Some(naming) = &naming {
                let _ = self.requests.send((self.revision, naming.clone()));
            }
            self.naming = naming;
        }
        while let Ok((revision, result)) = self.results.try_recv() {
            if revision == self.revision {
                self.resolved = Some(result);
            }
        }
        self.resolved.as_ref()
    }
}
