//! Refine the whole-pixel match using detail visible in both green planes.
//! Small changes in film transport can vary across a frame. Fit one affine
//! displacement to the reliable patches so flat areas can't drift independently.
use super::{MAX_PREDICTED_LONG, MIN_BASE_SIGNAL, X_MARGIN, Y_MARGIN};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Plane {
    pub origin: f32,
    pub x: f32,
    pub y: f32,
}

impl Plane {
    pub fn at(self, x: f32, y: f32) -> f32 {
        self.origin + self.x * x + self.y * y
    }
}

#[derive(Clone, Copy)]
struct Patch {
    x: f32,
    y: f32,
    shift: [f32; 2],
}

struct Match<'a> {
    base: &'a [u16],
    long: &'a [u16],
    stride: usize,
    offset: isize,
    factor: f32,
}

// A five-tap binomial filter and its first derivatives. Only the motion
// estimator sees these smoothed values. Keep all neighbourhoods in range.
fn feature(plane: &[u16], start: usize, stride: usize, scale: f32) -> [f32; 3] {
    const SMOOTH: [f32; 5] = [1., 4., 6., 4., 1.];
    const SLOPE: [f32; 5] = [-2., -4., 0., 4., 2.];
    let (mut level, mut dx, mut dy) = (0., 0., 0.);
    for row in 0..5 {
        let i = start + row * stride;
        let mut sum = 0.;
        let mut slope = 0.;
        for col in 0..5 {
            let s = f32::from(plane[i + col]);
            sum += s * SMOOTH[col];
            slope += s * SLOPE[col];
        }
        level += sum * SMOOTH[row];
        dx += slope * SMOOTH[row];
        dy += sum * SLOPE[row];
    }
    [level, dx, dy].map(|v| v * scale / 256.)
}

impl Match<'_> {
    fn detail(&self, index: usize) -> Option<[f32; 4]> {
        let a = feature(self.base, index, self.stride, self.factor);
        let b = feature(
            self.long,
            index.wrapping_add_signed(self.offset),
            self.stride,
            1.,
        );
        let usable = self.factor * MIN_BASE_SIGNAL..MAX_PREDICTED_LONG;
        if !usable.contains(&a[0]) || !usable.contains(&b[0]) {
            return None;
        }
        Some([a[0], b[0], (a[1] + b[1]) * 0.5, (a[2] + b[2]) * 0.5])
    }

    fn patch(&self, x: usize, y: usize, side: usize) -> Option<Patch> {
        // Subtract nearby samples to cancel black-level and response offsets.
        // Solve gradient · displacement = base - long in least squares.
        const STEP: usize = 7;
        const MIN_PAIRS: usize = 128;
        const MIN_CORRELATION: f64 = 0.8;
        let (mut xx, mut xy, mut yy, mut xt, mut yt) = (0., 0., 0., 0., 0.);
        let (mut aa, mut ab, mut bb) = (0., 0., 0.);
        let mut count = 0;
        for (line, row) in (y..y + side - 8).step_by(STEP).enumerate() {
            for col in (x..x + side - 8).step_by(STEP) {
                let i = row * self.stride + col;
                let neighbour = if line % 2 == 0 {
                    i + 4
                } else {
                    i + 4 * self.stride
                };
                let (Some(p), Some(q)) = (self.detail(i), self.detail(neighbour)) else {
                    continue;
                };
                let [a, b, gx, gy] = std::array::from_fn(|k| f64::from(p[k] - q[k]));
                let difference = a - b;
                xx += gx * gx;
                xy += gx * gy;
                yy += gy * gy;
                xt += gx * difference;
                yt += gy * difference;
                aa += a * a;
                ab += a * b;
                bb += b * b;
                count += 1;
            }
        }
        // Flat regions, one-directional edges and unrelated patterns can't
        // establish a two-dimensional shift.
        let det = xx * yy - xy * xy;
        if count < MIN_PAIRS
            || ab <= MIN_CORRELATION * (aa * bb).sqrt()
            || det <= 0.01 * (xx + yy).powi(2)
        {
            return None;
        }
        let shift = [
            ((xt * yy - yt * xy) / det) as f32,
            ((yt * xx - xt * xy) / det) as f32,
        ];
        if shift.iter().any(|d| d.abs() > 1.) {
            return None;
        }
        Some(Patch {
            x: (x + side / 2) as f32,
            y: (y + side / 2) as f32,
            shift,
        })
    }
}

// Centre the patch coordinates before fitting. When the matches lie along
// a narrow strip, estimate translation alone instead of extrapolating a tilt.
fn fit(patches: &[Patch]) -> [Plane; 2] {
    let mean =
        |f: &dyn Fn(&Patch) -> f32| patches.iter().map(f).sum::<f32>() / patches.len() as f32;
    let cx = mean(&|p| p.x);
    let cy = mean(&|p| p.y);
    let xx = mean(&|p| (p.x - cx).powi(2));
    let xy = mean(&|p| (p.x - cx) * (p.y - cy));
    let yy = mean(&|p| (p.y - cy).powi(2));
    let det = xx * yy - xy * xy;
    std::array::from_fn(|axis| {
        let center = mean(&|p| p.shift[axis]);
        if det <= 0.01 * (xx + yy).powi(2) {
            return Plane {
                origin: center,
                ..Plane::default()
            };
        }
        let xt = mean(&|p| (p.x - cx) * (p.shift[axis] - center));
        let yt = mean(&|p| (p.y - cy) * (p.shift[axis] - center));
        let x = (xt * yy - yt * xy) / det;
        let y = (yt * xx - xt * xy) / det;
        Plane {
            origin: center - cx * x - cy * y,
            x,
            y,
        }
    })
}

pub(super) fn refine(
    base: &[u16],
    long: &[u16],
    width: usize,
    height: usize,
    offset: isize,
    factor: f32,
) -> Option<[Plane; 2]> {
    const SIDE: usize = 256;
    const MIN_PATCHES: usize = 6;
    const MAX_RESIDUAL: f32 = 0.16;
    // Below the noise of the patch estimates, leave the samples untouched.
    // Reject extrapolation beyond a pixel and a quarter at any frame corner.
    const MIN_SHIFT: f32 = 0.025;
    const MAX_SHIFT: f32 = 1.25;
    let region = Match {
        base,
        long,
        stride: width,
        offset,
        factor,
    };
    let mx = X_MARGIN.max(width / 20);
    let my = Y_MARGIN.max(height / 20);
    let mut patches = Vec::new();
    for y in (my..=(height - my).saturating_sub(SIDE)).step_by(SIDE) {
        for x in (mx..=(width - mx).saturating_sub(SIDE)).step_by(SIDE) {
            if let Some(patch) = region.patch(x, y, SIDE) {
                patches.push(patch);
            }
        }
    }
    if patches.len() < MIN_PATCHES {
        return None;
    }
    let first = fit(&patches);
    let total = patches.len();
    patches.retain(|p| {
        first
            .iter()
            .zip(p.shift)
            .all(|(plane, d)| (plane.at(p.x, p.y) - d).abs() < MAX_RESIDUAL)
    });
    if patches.len() < MIN_PATCHES || patches.len() * 4 < total * 3 {
        return None;
    }
    let field = fit(&patches);
    // No interpolation for an exact integer match or an unreliable fit.
    let mut largest = 0f32;
    for p in field {
        for x in [0., width as f32] {
            for y in [0., height as f32] {
                largest = largest.max(p.at(x, y).abs());
            }
        }
    }
    (MIN_SHIFT..=MAX_SHIFT).contains(&largest).then_some(field)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Evaluate both exposures analytically so the fixture does not depend on
    // the interpolator under test. Include a whole-pixel shift as well as drift.
    #[test]
    fn recovers_fractional_motion_across_the_frame() {
        let (w, h) = (1536, 1152);
        let detail = |x: f32, y: f32| {
            4500.
                + 1200. * (x * 0.33 + y * 0.13).sin()
                + 1900. * (y * 0.27 - x * 0.11).cos()
                + 700. * (y * 0.45 + x * 0.47).cos()
        };
        let mut base = Vec::with_capacity(w * h);
        let mut long = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let (x, y) = (x as f32, y as f32);
                let sx = 0.1 + x * 0.0003;
                let sy = -0.34 + y * 0.0002;
                base.push(detail(x + sx, y + sy).round() as u16);
                long.push((detail(x - 2., y + 1.) * 4.).round() as u16);
            }
        }
        let estimate = refine(&base, &long, w, h, 2 - w as isize, 4.).unwrap();
        for (x, y) in [(150., 250.), (768., 550.), (1280., 860.)] {
            assert!((estimate[0].at(x, y) - (0.1 + x * 0.0003)).abs() < 0.035);
            assert!((estimate[1].at(x, y) - (-0.34 + y * 0.0002)).abs() < 0.035);
        }
        let exact: Vec<u16> = base.iter().map(|v| v * 4).collect();
        assert!(refine(&base, &exact, w, h, 0, 4.).is_none());
        assert!(refine(&base, &vec![u16::MAX; w * h], w, h, 0, 4.).is_none());

        // Exercise the actual merge, including the sign of the integer shift
        // and the tone fit. All three planes must sample the same coordinates.
        use crate::multi_exposure::{ExposureStep, Samples, merge};
        let mut first = Samples {
            colors: vec![base.clone(); 3],
            ir: None,
        };
        let second = Samples {
            colors: vec![long; 3],
            ir: None,
        };
        merge(&mut first, &second, w, h, ExposureStep::Two).unwrap();
        assert!(first.colors.windows(2).all(|pair| pair[0] == pair[1]));
        let mut error = 0u64;
        for row in 32..h - 32 {
            let span = row * w + 32..(row + 1) * w - 32;
            for i in span {
                error += u64::from(first.colors[0][i].abs_diff(base[i]));
            }
        }
        let mean_error = error as f64 / ((w - 64) * (h - 64)) as f64;
        assert!(mean_error < 20., "Mean error {mean_error} scanner levels");
    }
}
