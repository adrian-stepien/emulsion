use super::*;

impl Desktop {
    pub(super) fn review_opened(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        scan: preview::OpenedScan,
    ) {
        if let Some(review) = &mut self.review
            && review.path() == path
        {
            review.unreadable_hdri.remove(&path);
            if scan.format.imported() {
                if !review.hdri_paths.contains(&path) {
                    review.hdri_paths.push(path.clone());
                }
                if scan.format == ScanFormat::RgbiTiff
                    && let Some(version) = scan.scan_version
                    && review
                        .tiff_inputs
                        .get(&path)
                        .is_none_or(|input| input.version != version)
                {
                    review.hdri_settings.remove(&path);
                    review.tiff_inputs.insert(
                        path.clone(),
                        preview::raw_tiff::Input {
                            version,
                            dpi: scan.dpi,
                        },
                    );
                }
            } else if review.tiff_inputs.remove(&path).is_some() {
                // A header can look valid even when the infrared strips are damaged.
                review.hdri_paths.retain(|p| p != &path);
                review.hdri_settings.remove(&path);
            }
            let geometry = ReviewGeometry {
                path,
                size: scan.planes.rgb.resolution(),
                tiff_crop: scan.tiff_crop,
            };
            let previous = review.previous_geometry.take();
            let comparison_pan = review.comparison_pan.take().unwrap_or(self.pan);
            if self.actual_pixels
                && let Some(delta) = previous.and_then(|old| old.paired_center_delta(&geometry))
            {
                // Pan is measured in screen points, while crop coordinates are pixels.
                self.pan = comparison_pan + delta / ctx.pixels_per_point();
                review.comparison_pan = Some(self.pan);
            }
            let dpi = review
                .tiff_inputs
                .get(&geometry.path)
                .map_or(scan.dpi, |input| input.dpi);
            let mut images = Images::new(ctx, "Opened scan", scan.planes, dpi);
            images.comparison = scan.comparison.map(|view| view.upload(ctx, &images.rgb));
            review.before_ice = true;
            review.ice_update_stopped = false;
            if let Some(report) = &scan.streaks {
                self.review_streaks.replace(None, report);
            }
            review.opened = Some(OpenedImage {
                streaks: scan.streaks,
                images,
                geometry,
                can_export_tiff: scan.can_export_tiff,
                format: scan.format,
                bits: scan.bits,
                saved_tiff: scan.saved_tiff,
                nkscan_ice: scan.nkscan_ice,
                scan_version: scan.scan_version,
            });
            review.restore_ice_view(&mut self.ice_cache);
        }
    }

    pub(super) fn review_ice_ready(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        image: preview::Rgb,
        mode: IceReview,
    ) {
        if let Some(review) = &mut self.review
            && review.path() == path
            && review.ice_preview() == Some(mode)
            && let Some(opened) = &mut review.opened
            && let Some(version) = opened.scan_version
            && opened.geometry.size == image.image.resolution()
        {
            let corrected = RgbTextures::new(ctx, "Saved scan after ICE", image);
            opened
                .images
                .replace_with_ice(corrected.clone(), mode.quality());
            review.last_ice = Some(mode);
            self.ice_cache
                .remember(path, version, mode, None, corrected);
        }
    }

    pub(super) fn tiff_updated(&mut self, update: ice::Update, target: ice::Target) {
        if self.viewed_master.as_ref() == Some(&update.source)
            && self.master_ice.is_some_and(|s| s.version == update.version)
            && let Some(saved) = &mut self.master_tiff
        {
            saved.target = Some(target);
        }
        if let Some(review) = &mut self.review
            && review.path() == update.source
            && let Some(opened) = &mut review.opened
            && opened.scan_version == Some(update.version)
            && let Some(saved) = &mut opened.saved_tiff
        {
            saved.target = Some(target);
            opened.can_export_tiff = false;
        }
        for frame in &mut self.frames {
            if frame.master.as_ref() == Some(&update.source)
                && frame.saved.as_ref() == Some(&update.source)
            {
                frame.saved = Some(update.path.clone());
            }
        }
    }

    pub(super) fn tiff_exported(&mut self, path: PathBuf) {
        if let Some(review) = &mut self.review
            && review.path() == path
            && let Some(opened) = &mut review.opened
        {
            opened.can_export_tiff = false;
            if let Some(saved) = &mut opened.saved_tiff {
                saved.target = ice::Target::read(&path, saved.crop, saved.ice).ok();
            }
        }
    }

    pub(super) fn master_result(&mut self, ctx: &egui::Context, result: MasterResult) {
        match result {
            MasterResult::Opened(path, image)
                if self.viewed_master.as_ref() == Some(&path) && self.master_images.is_none() =>
            {
                match image {
                    Ok(scan) => self.master_opened(ctx, path, *scan),
                    Err(error) => {
                        self.master_error =
                            Some(format!("Could not open the saved image: {error:#}"))
                    }
                }
            }
            MasterResult::Corrected(path, quality, version, image)
                if self.viewed_master.as_ref() == Some(&path)
                    && let Some(saved) = self.master_ice
                    && saved.quality == quality
                    && saved.version == version
                    && let Some(images) = &mut self.master_images =>
            {
                self.master_ice_pending = false;
                match image {
                    Ok(mut image) if images.rgb.resolution() == image.image.resolution() => {
                        if let Some(gain) = saved.additional_gain {
                            preview::apply_display_gain(&mut image.image, gain);
                        }
                        let corrected = RgbTextures::new(ctx, "Saved capture after ICE", *image);
                        images.replace_with_ice(corrected.clone(), quality);
                        self.ice_cache.remember(
                            path,
                            version,
                            IceReview::Nkscan(quality),
                            saved.additional_gain,
                            corrected,
                        );
                    }
                    Ok(_) => {
                        self.master_ice_error =
                            Some("The saved capture dimensions changed.".into());
                        self.show_before_ice = true;
                    }
                    Err(error) => {
                        self.master_ice_error =
                            Some(format!("Could not show After ICE: {error:#}"));
                        self.show_before_ice = true;
                    }
                }
            }
            _ => {}
        }
    }

    fn master_opened(&mut self, ctx: &egui::Context, path: PathBuf, scan: preview::OpenedScan) {
        let preview::OpenedScan {
            comparison,
            mut planes,
            preview_gain,
            dpi,
            nkscan_ice,
            saved_tiff,
            scan_version,
            ..
        } = scan;
        let mut additional_gain = None;
        if preview_gain.is_none()
            && self.film == Film::Negative
            && let Some(frame) = self.frames.get(self.active)
            && frame.master.as_ref() == Some(&path)
            && let Some(reference) = &frame.strip_reference
            && let Some(gain) =
                preview::match_negative_preview(&planes.rgb, reference, planes.rgb.resolution()[0])
        {
            preview::apply_display_gain(&mut planes.rgb, gain);
            additional_gain = Some(gain);
        }
        self.master_tiff = saved_tiff;
        // The TIFF may finish while the master reader is decoding the DNG.
        if let Some(saved) = &mut self.master_tiff
            && saved.target.is_some_and(|t| t.version.is_none())
            && self.frames.iter().any(|f| {
                f.master.as_ref() == Some(&path) && f.saved.as_ref().is_some_and(|p| p != &path)
            })
        {
            saved.target = ice::Target::read(&path, saved.crop, saved.ice).ok();
        }
        self.master_ice = nkscan_ice
            .zip(scan_version)
            .filter(|_| planes.ir.is_some())
            .map(|(quality, version)| SavedCaptureIce {
                quality,
                version,
                additional_gain,
            });
        if self.master_ice.is_some() {
            self.show_before_ice = !self.prefer_after_ice;
        }
        let mut images = Images::new(ctx, "Saved capture", planes, dpi);
        images.comparison = comparison.map(|view| view.upload(ctx, &images.rgb));
        if let Some(saved) = self.master_ice
            && let Some(cached) = self.ice_cache.get(
                &path,
                saved.version,
                IceReview::Nkscan(saved.quality),
                saved.additional_gain,
            )
        {
            images.replace_with_ice(cached, saved.quality);
        }
        self.master_images = Some(images);
    }
}
