//! Background conversion stages.

use super::*;

/// Accept only managed `app-background-*.png` filenames without directory separators or traversal.
pub(crate) fn sanitize_background_filename(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(part)), None) => {
            let text = part.to_str()?;
            let has_valid_shape = text.starts_with(MANAGED_BACKGROUND_PREFIX)
                && text.ends_with(".png")
                && text.len() > MANAGED_BACKGROUND_PREFIX.len() + 4;
            if !has_valid_shape || text.contains('/') || text.contains('\\') {
                None
            } else {
                Some(text.to_owned())
            }
        }
        _ => None,
    }
}

/// Resolve a sanitized managed background file name inside the directory containing `settings_path`.
pub(crate) fn resolve_managed_background_path(
    settings_path: &Path,
    filename: &str,
) -> Option<PathBuf> {
    let clean = sanitize_background_filename(filename)?;
    Some(config_parent_dir(settings_path).join(clean))
}

/// Best-effort deletion of a managed background PNG file beside `settings_path`.
pub(crate) fn remove_managed_background_file(settings_path: &Path, filename: &str) {
    if let Some(path) = resolve_managed_background_path(settings_path, filename) {
        let _ = std::fs::remove_file(path);
    }
}

/// Extract a dominant chromatic RGB accent seed from an RGBA image, or `None` if grayscale.
pub(crate) fn extract_background_accent(rgba: &[u8], width: u32, height: u32) -> Option<[u8; 3]> {
    if width == 0 || height == 0 || rgba.len() < (width as usize) * (height as usize) * 4 {
        return None;
    }
    const BUCKETS: usize = 36;
    let mut bucket_weights = [0.0_f32; BUCKETS];
    let mut bucket_rgb = [[0.0_f32; 3]; BUCKETS];

    let step_x = (width / 64).max(1) as usize;
    let step_y = (height / 64).max(1) as usize;
    let stride_w = width as usize;

    for y in (0..height as usize).step_by(step_y) {
        for x in (0..stride_w).step_by(step_x) {
            let offset = (y * stride_w + x) * 4;
            let alpha = rgba[offset + 3];
            if alpha < 128 {
                continue;
            }
            let r = rgba[offset];
            let g = rgba[offset + 1];
            let b = rgba[offset + 2];
            let (hue, sat, lum) = theme::rgb_to_hsl(r, g, b);
            if sat < 0.14 || !(0.08..=0.92).contains(&lum) {
                continue;
            }
            let lum_balance = 1.0 - (2.0 * lum - 1.0).abs() * 0.5;
            let weight = sat * sat * lum_balance * (alpha as f32 / 255.0);
            let bucket = ((hue / 10.0).floor() as usize) % BUCKETS;
            bucket_weights[bucket] += weight;
            bucket_rgb[bucket][0] += r as f32 * weight;
            bucket_rgb[bucket][1] += g as f32 * weight;
            bucket_rgb[bucket][2] += b as f32 * weight;
        }
    }

    let mut best_bucket = 0;
    let mut best_score = 0.0_f32;
    for bucket in 0..BUCKETS {
        let prev = (bucket + BUCKETS - 1) % BUCKETS;
        let next = (bucket + 1) % BUCKETS;
        let smoothed =
            bucket_weights[bucket] + 0.35 * (bucket_weights[prev] + bucket_weights[next]);
        if smoothed > best_score {
            best_score = smoothed;
            best_bucket = bucket;
        }
    }

    if best_score < 0.05 {
        return None;
    }

    let prev = (best_bucket + BUCKETS - 1) % BUCKETS;
    let next = (best_bucket + 1) % BUCKETS;
    let mut total_w = 0.0_f32;
    let mut sum_rgb = [0.0_f32; 3];
    for idx in [prev, best_bucket, next] {
        let neighbor_scale = if idx == best_bucket { 1.0 } else { 0.5 };
        total_w += bucket_weights[idx] * neighbor_scale;
        for channel in 0..3 {
            sum_rgb[channel] += bucket_rgb[idx][channel] * neighbor_scale;
        }
    }
    if total_w <= 1e-6 {
        return None;
    }

    Some([
        (sum_rgb[0] / total_w).round().clamp(0.0, 255.0) as u8,
        (sum_rgb[1] / total_w).round().clamp(0.0, 255.0) as u8,
        (sum_rgb[2] / total_w).round().clamp(0.0, 255.0) as u8,
    ])
}

/// Decode, resize, and atomically persist a background image into the config directory.
pub(crate) fn import_background_image(
    source_path: &Path,
    settings_path: &Path,
    previous_filename: Option<&str>,
) -> Result<ImportedBackground, String> {
    let reader = ImageReader::open(source_path)
        .map_err(|err| format!("Could not open background image: {err}"))?
        .with_guessed_format()
        .map_err(|err| format!("Could not read background image format: {err}"))?;
    let mut img = reader
        .decode()
        .map_err(|err| format!("Could not decode background image: {err}"))?;
    if img.width().max(img.height()) > MAX_BACKGROUND_EDGE {
        img = img.resize(
            MAX_BACKGROUND_EDGE,
            MAX_BACKGROUND_EDGE,
            FilterType::Triangle,
        );
    }
    let has_alpha = img.color().has_alpha();
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err("Background image has zero dimensions.".into());
    }
    let accent = extract_background_accent(rgba.as_raw(), width, height);

    let parent = config_parent_dir(settings_path);
    std::fs::create_dir_all(parent)
        .map_err(|err| format!("Could not create config directory: {err}"))?;
    let filename = format!("{MANAGED_BACKGROUND_PREFIX}{}.png", uuid::Uuid::new_v4());
    let dest_path = parent.join(&filename);
    let mut temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|err| format!("Could not create temporary background file: {err}"))?;
    {
        let encoder = PngEncoder::new_with_quality(
            temp.as_file_mut(),
            CompressionType::Fast,
            PngFilterType::Sub,
        );
        if has_alpha {
            encoder
                .write_image(rgba.as_raw(), width, height, ExtendedColorType::Rgba8)
                .map_err(|err| format!("Could not encode background image: {err}"))?;
        } else {
            let rgb = image::DynamicImage::ImageRgba8(rgba.clone()).into_rgb8();
            encoder
                .write_image(rgb.as_raw(), width, height, ExtendedColorType::Rgb8)
                .map_err(|err| format!("Could not encode background image: {err}"))?;
        }
    }
    temp.as_file_mut()
        .sync_all()
        .map_err(|err| format!("Could not flush background image: {err}"))?;
    temp.persist(&dest_path)
        .map_err(|err| format!("Could not save background image: {}", err.error))?;

    if let Some(prev) = previous_filename {
        if prev != filename {
            remove_managed_background_file(settings_path, prev);
        }
    }

    Ok(ImportedBackground {
        filename,
        rgba: rgba.into_raw(),
        width,
        height,
        accent,
    })
}

/// Prepare a background image asynchronously, persisting a managed PNG when `settings_path` is known.
pub(crate) fn prepare_background_import(
    source_path: &Path,
    settings_path: Option<&Path>,
) -> Result<PreparedBackground, String> {
    if let Some(settings_path) = settings_path {
        let imported = import_background_image(source_path, settings_path, None)?;
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [imported.width as usize, imported.height as usize],
            &imported.rgba,
        );
        return Ok(PreparedBackground {
            filename: imported.filename,
            image,
            accent: imported.accent,
        });
    }

    let reader = ImageReader::open(source_path)
        .map_err(|err| format!("Could not open background image: {err}"))?
        .with_guessed_format()
        .map_err(|err| format!("Could not read background image format: {err}"))?;
    let mut img = reader
        .decode()
        .map_err(|err| format!("Could not decode background image: {err}"))?;
    if img.width().max(img.height()) > MAX_BACKGROUND_EDGE {
        img = img.resize(
            MAX_BACKGROUND_EDGE,
            MAX_BACKGROUND_EDGE,
            FilterType::Triangle,
        );
    }
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err("Background image has zero dimensions.".into());
    }
    let accent = extract_background_accent(rgba.as_raw(), width, height);
    let filename = source_path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(sanitize_background_filename)
        .unwrap_or_else(|| "app-background.png".into());
    let image =
        egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba.as_raw());
    Ok(PreparedBackground {
        filename,
        image,
        accent,
    })
}

/// Decode a previously imported managed background PNG from beside `settings_path`.
pub(crate) fn load_managed_background(
    settings_path: &Path,
    filename: &str,
) -> Result<LoadedBackground, String> {
    let path = resolve_managed_background_path(settings_path, filename)
        .ok_or_else(|| "Invalid managed background filename.".to_string())?;
    let reader = ImageReader::open(&path)
        .map_err(|err| format!("Could not open managed background: {err}"))?
        .with_guessed_format()
        .map_err(|err| format!("Could not detect managed background format: {err}"))?;
    let img = reader
        .decode()
        .map_err(|err| format!("Could not decode managed background: {err}"))?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err("Managed background image has zero dimensions.".into());
    }
    let accent = extract_background_accent(rgba.as_raw(), width, height);
    Ok(LoadedBackground {
        rgba: rgba.into_raw(),
        width,
        height,
        accent,
    })
}
