//! Extra repair for long, thin scratches left after Normal ICE.
pub(crate) mod density;
pub(crate) mod ridge;
pub(crate) mod traces;

pub type Rgb = [Vec<u16>; 3];

/// Require at least two algorithms to agree on the sign of a change.
pub fn median(mut a: Rgb, b: &Rgb, c: &Rgb) -> Rgb {
    for k in 0..3 {
        for ((x, &y), &z) in a[k].iter_mut().zip(&b[k]).zip(&c[k]) {
            *x = (*x).clamp(y.min(z), y.max(z));
        }
    }
    a
}

/// Exact three-way median. If ridge and traces agree, the density estimate
/// cannot change that channel. Only fit density near their disagreements.
pub fn agreement(width: usize, height: usize, raw: &Rgb, ir: &[u16], normal: &Rgb) -> Rgb {
    assert!(
        width.checked_mul(height) == Some(ir.len())
            && raw.iter().chain(normal).all(|p| p.len() == ir.len())
    );
    let mut ridge_rgb = normal.clone();
    let mut trace_rgb = normal.clone();
    std::thread::scope(|scope| {
        scope.spawn(|| ridge::apply(width, height, raw, ir, &mut ridge_rgb));
        traces::apply(width, height, raw, ir, &mut trace_rgb);
    });
    const TILE: usize = 16;
    let cols = width.div_ceil(TILE);
    let mut active = vec![false; cols * height.div_ceil(TILE)];
    let mut any = false;
    for y in 0..height {
        for x in 0..width {
            let pixel = y * width + x;
            if ridge_rgb[0][pixel] == trace_rgb[0][pixel]
                && ridge_rgb[1][pixel] == trace_rgb[1][pixel]
                && ridge_rgb[2][pixel] == trace_rgb[2][pixel]
            {
                continue;
            }
            any = true;
            let reach = density::REACH;
            for row in y.saturating_sub(reach) / TILE..=(y + reach).min(height - 1) / TILE {
                for col in x.saturating_sub(reach) / TILE..=(x + reach).min(width - 1) / TILE {
                    active[row * cols + col] = true;
                }
            }
        }
    }
    if !any {
        return ridge_rgb;
    }
    let mut density_rgb = normal.clone();
    density::apply_where(width, height, raw, ir, &mut density_rgb, |x, y| {
        active[(y / TILE) * cols + x / TILE]
    });
    median(ridge_rgb, &trace_rgb, &density_rgb)
}
