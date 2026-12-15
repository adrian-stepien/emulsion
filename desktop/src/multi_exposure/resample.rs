//! Interpolate only the longer exposure. A windowed sinc keeps fine detail
//! near the scanner's resolution limit. Round once after both axes.
use super::registration::Plane;
use std::{f32::consts::PI, sync::OnceLock};

// Lanczos-16 keeps the response flat through 0.4 cycles/pixel. Tabulate
// the phases once so the inner loops need no trigonometry.
const RADIUS: usize = 16;
const TAPS: usize = 2 * RADIUS;
const PHASES: usize = 1024;
type Kernel = [f32; TAPS];

fn kernels() -> &'static [Kernel] {
    static TABLE: OnceLock<Vec<Kernel>> = OnceLock::new();
    TABLE.get_or_init(|| {
        fn sinc(t: f32) -> f32 {
            if t == 0. {
                1.
            } else if t.fract() == 0. {
                0.
            } else {
                (PI * t).sin() / (PI * t)
            }
        }
        (0..=PHASES)
            .map(|phase| {
                let weights: Kernel = std::array::from_fn(|i| {
                    let t = i as f32 - (RADIUS - 1) as f32 - phase as f32 / PHASES as f32;
                    sinc(t) * sinc(t / RADIUS as f32)
                });
                let total = weights.iter().sum::<f32>();
                weights.map(|v| v / total)
            })
            .collect()
    })
}

#[inline]
fn sample(
    index: usize,
    delta: f32,
    table: &[Kernel],
    limit: usize,
    at: impl Fn(usize) -> f32,
) -> f32 {
    let whole = delta.floor();
    let phase = ((delta - whole) * PHASES as f32).round() as usize;
    let start = index as isize + whole as isize - (RADIUS - 1) as isize;
    let mut sum = 0.;
    if start >= 0 && start as usize + TAPS <= limit {
        for (i, &weight) in table[phase].iter().enumerate() {
            sum += at(start as usize + i) * weight;
        }
    } else {
        for (i, &weight) in table[phase].iter().enumerate() {
            sum += at((start + i as isize).clamp(0, limit as isize - 1) as usize) * weight;
        }
    }
    sum
}

fn plane(input: &[u16], width: usize, height: usize, [dx, dy]: [Plane; 2]) -> Vec<u16> {
    let table = kernels();
    let mut output = vec![0; input.len()];
    let mut row = vec![0f32; width];
    // Horizontal sampling uses u = x + dx(x,y). Evaluate the vertical
    // displacement at the inverse x so the two passes compose exactly.
    let slope = dy.x / (1. + dx.x);
    for (y, out) in output.chunks_exact_mut(width).enumerate() {
        let shift_x = dx.at(0., y as f32);
        let shift_y = dy.at(0., y as f32) - slope * shift_x;
        for (x, value) in row.iter_mut().enumerate() {
            *value = sample(y, shift_y + slope * x as f32, table, height, |j| {
                f32::from(input[j * width + x])
            });
        }
        for (x, value) in out.iter_mut().enumerate() {
            *value = sample(x, shift_x + dx.x * x as f32, table, width, |i| row[i]).round() as u16;
        }
    }
    output
}

pub(super) fn align(
    input: &[Vec<u16>],
    width: usize,
    height: usize,
    integer: (isize, isize),
    mut field: [Plane; 2],
) -> [Vec<u16>; 3] {
    // Leave the integer offset to the existing overlap and preview logic.
    for p in &mut field {
        p.origin = p.at(-(integer.0 as f32), -(integer.1 as f32));
    }
    std::thread::scope(|scope| {
        let red = scope.spawn(|| plane(&input[0], width, height, field));
        let green = scope.spawn(|| plane(&input[1], width, height, field));
        let blue = plane(&input[2], width, height, field);
        [red.join().unwrap(), green.join().unwrap(), blue]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn full_range_integer_samples_are_exact_even_at_edges() {
        let (w, h) = (101, 77);
        let signal: Vec<u16> = (0..w * h).map(|i| (i * 7919) as u16).collect();
        assert_eq!(plane(&signal, w, h, [Plane::default(); 2]), signal);
        let fractional = Plane {
            origin: -0.47,
            x: 0.0002,
            y: 0.0001,
        };
        let flat = vec![65535; w * h];
        assert_eq!(plane(&flat, w, h, [fractional; 2]), flat);
    }

    #[test]
    fn preserves_fine_detail_at_half_pixel_displacement() {
        let (w, h) = (256, 128);
        // 0.4 cycles per pixel, 80% of the sampling limit. A half-pixel
        // shift is where simple linear interpolation loses most contrast.
        let pattern = |x: f32, y: f32| {
            26000. + 11000. * (TAU * 0.4 * x).sin() + 8300. * (TAU * 0.4 * y).cos()
        };
        let samples: Vec<u16> = (0..w * h)
            .map(|i| pattern((i % w) as f32, (i / w) as f32).round() as u16)
            .collect();
        let offset = |origin| Plane {
            origin,
            ..Plane::default()
        };
        let shifted = plane(&samples, w, h, [offset(0.5), offset(-0.5)]);
        for y in RADIUS..h - RADIUS {
            for x in RADIUS..w - RADIUS {
                let expected = pattern(x as f32 + 0.5, y as f32 - 0.5);
                assert!(
                    (f32::from(shifted[y * w + x]) - expected).abs() < 0.005 * (11000. + 8300.)
                );
            }
        }
    }
}
