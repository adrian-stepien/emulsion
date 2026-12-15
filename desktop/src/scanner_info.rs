//! A snapshot from connection or an adapter change. Painting it never queries the scanner.
use super::*;
use nkscan::{protocol::caps::Capabilities, transport::usb::UsbInfo};

pub struct ScannerInfo {
    pub frame_sizes: Vec<nkscan::protocol::caps::film::FilmFormat>,
    pub can_autofocus: bool,
    pub strip_feeder: bool,
    pub medium_format: bool,
    vendor: String,
    product: String,
    revision: String,
    adapter: String,
    holder: Option<String>,
    usb: Option<UsbInfo>,
    pub optical_dpi: [u16; 2],
    depth: u8,
    pixels: u16,
    lines: u8,
}

impl ScannerInfo {
    pub fn new(caps: &Capabilities, mount: bool, usb: Option<UsbInfo>) -> Self {
        let address = &caps.address;
        let adapter = match caps.adapter.as_deref() {
            Some("6Strip" | "Strip") => "SA-21 strip adapter",
            Some("36Strip") => "SA-30 roll adapter",
            Some("Mount")
                if mount
                    && caps.identity.model() != Some(nkscan::protocol::model::Model::Ls5000) =>
            {
                "Manual adapter"
            }
            Some("Mount") if mount => "MA-21 manual adapter",
            Some(name) if !name.is_empty() => name,
            _ => "Adapter unknown",
        };
        let holder = match caps.holder.as_deref() {
            Some("FH3" | "FH-3") => Some("FH-3 film holder".into()),
            Some(name) if !name.is_empty() => Some(name.to_owned()),
            _ => None,
        };
        use nkscan::scan::framing::Framing;
        let frame_sizes = if matches!(
            Framing::choose(caps),
            Framing::Thumbnail | Framing::Perforation
        ) {
            nkscan::protocol::caps::film::FilmFormat::choices(caps)
        } else {
            vec![]
        };
        Self {
            frame_sizes,
            can_autofocus: caps
                .features
                .execute
                .supports(nkscan::protocol::data::Op::AutoFocus)
                && !caps
                    .features
                    .cooperation
                    .contains(nkscan::protocol::caps::other::HostCooperation::AUTOFOCUS),
            strip_feeder: scanner::watches_strip(caps),
            medium_format: caps.identity.is_mf_scanner(),
            vendor: caps.identity.vendor.clone(),
            product: caps.identity.product.clone(),
            revision: caps.identity.revision.clone(),
            adapter: adapter.into(),
            holder,
            usb,
            optical_dpi: [address.x_axis.optical_dpi, address.y_axis.optical_dpi],
            depth: address.bit_depth,
            pixels: address.ccd_pixels,
            lines: address.lines,
        }
    }

    pub fn label(&self) -> String {
        if let Some(holder) = &self.holder {
            let adapter = self
                .adapter
                .strip_suffix(" manual adapter")
                .unwrap_or(&self.adapter);
            format!("{} · {adapter} · {holder}", self.product)
        } else {
            format!("{} · {}", self.product, self.adapter)
        }
    }

    fn serial(&self) -> Option<&str> {
        self.usb
            .as_ref()?
            .serial_number
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
    }

    fn connection(&self) -> String {
        match self.usb.as_ref().map(|usb| usb.speed_bps) {
            Some(Some(bps)) => format!("USB · {} Mbps", bps as f64 / 1e6),
            Some(None) => "USB".into(),
            None => "SCSI".into(),
        }
    }

    pub fn window(
        &self,
        ctx: &egui::Context,
        open: &mut bool,
        media: Option<String>,
        eject: Option<bool>,
    ) {
        egui::Window::new("Scanner Info")
            .open(open)
            .default_pos(ctx.content_rect().center() - vec2(184., 203.))
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.set_width(344.);
                ui.add_space(5.);
                ui.horizontal(|ui| {
                    ui.heading(format!("{} {}", self.vendor, self.product));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.colored_label(ACCENT, self.connection());
                    });
                });
                group(ui, "device", |ui| {
                    row(ui, "Firmware", &self.revision);
                    row(ui, "Serial number", self.serial().unwrap_or("Not reported"));
                    if let Some(usb) = &self.usb {
                        row(
                            ui,
                            "USB ID",
                            &format!("{:04X}:{:04X}", usb.vendor_id, usb.product_id),
                        );
                    }
                });
                ui.separator();
                group(ui, "adapter", |ui| {
                    row(ui, "Adapter", &self.adapter);
                    if let Some(holder) = &self.holder {
                        row(ui, "Holder", holder);
                    }
                    if let Some(media) = media {
                        row(ui, "Film", &media);
                    }
                    if let Some(off) = eject {
                        row(ui, "Auto-eject", if off { "Off" } else { "Unconfirmed" });
                    }
                });
                ui.separator();
                group(ui, "optics", |ui| {
                    let [x, y] = self.optical_dpi;
                    row(ui, "Optical resolution", &format!("{x} × {y} dpi"));
                    if self.pixels > 0 {
                        row(
                            ui,
                            "CCD",
                            &format!(
                                "{} pixels × {} {}",
                                self.pixels,
                                self.lines,
                                if self.lines == 1 { "line" } else { "lines" }
                            ),
                        );
                    }
                    if self.depth > 0 {
                        row(
                            ui,
                            "A/D conversion",
                            &format!("{} bits per channel", self.depth),
                        );
                    }
                });
            });
    }

    #[cfg(test)]
    pub fn example() -> Self {
        Self {
            frame_sizes: vec![],
            can_autofocus: true,
            strip_feeder: true,
            medium_format: false,
            vendor: "Nikon".into(),
            product: "LS-5000 ED".into(),
            revision: "1.02".into(),
            adapter: "SA-21 strip adapter".into(),
            holder: None,
            usb: Some(UsbInfo {
                vendor_id: 0x04b0,
                product_id: 0x4002,
                speed_bps: Some(480_000_000),
                serial_number: Some("00123456".into()),
            }),
            optical_dpi: [4000, 4000],
            depth: 16,
            pixels: 3946,
            lines: 2,
        }
    }
}

fn group(ui: &mut Ui, id: &str, rows: impl FnOnce(&mut Ui)) {
    ui.add_space(5.);
    egui::Grid::new(("scanner-info", id))
        .min_col_width(124.)
        .num_columns(2)
        .spacing([12., 6.])
        .show(ui, rows);
    ui.add_space(5.);
}

fn row(ui: &mut Ui, key: &str, value: &str) {
    ui.colored_label(MUTED, key);
    ui.add(egui::Label::new(value).selectable(true).wrap());
    ui.end_row();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{click_at, render_window, replace_worker_channels, visible_label};

    #[test]
    fn scanner_info_is_read_only_while_busy_and_closes_on_disconnect() {
        let ctx = egui::Context::default();
        let mut app = Desktop::new(&ctx, vec![]);
        let (events, commands) = replace_worker_channels(&mut app);
        app.next_discovery = None;
        app.connected = Some(ScannerInfo::example());
        app.busy = true;
        app.status = "Metering frame 3".into();
        let mut paint = |input| render_window(&ctx, &mut app, vec2(850., 620.), None, input);
        paint(vec![]);
        let mut view = paint(vec![]);
        for label in ["Scanner", "Scanner Info…"] {
            let pos = visible_label(&view, label)
                .unwrap_or_else(|| panic!("{label}"))
                .center();
            paint(click_at(pos));
            for _ in 0..4 {
                view = paint(vec![]);
            }
        }
        for label in [
            "Nikon LS-5000 ED",
            "00123456",
            "USB · 480 Mbps",
            "1.02",
            "3946 pixels × 2 lines",
        ] {
            assert!(visible_label(&view, label).is_some(), "{label}");
        }
        assert!(commands.try_recv().is_err());
        assert!(app.busy);
        assert_eq!(app.status, "Metering frame 3");
        events.send(Event::Disconnected).unwrap();
        app.handle_events(&ctx);
        assert!(!app.studio.show_scanner_info && app.connected.is_none());
    }

    #[test]
    fn missing_usb_fields_do_not_substitute_a_device_id_for_the_serial() {
        let mut info = ScannerInfo::example();
        let usb = info.usb.as_mut().unwrap();
        usb.serial_number = Some("    ".into());
        usb.speed_bps = None;
        assert_eq!(info.serial(), None);
        assert_eq!(info.connection(), "USB");
        info.usb = None;
        assert_eq!(info.serial(), None);
        assert_eq!(info.connection(), "SCSI");
    }
}
