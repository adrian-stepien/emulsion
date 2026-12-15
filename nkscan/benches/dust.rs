use divan::counter::ItemsCount;
use nkscan::{
    dust::{self, Options, Prescan},
    scan::profile::Film,
};
use std::sync::LazyLock;

fn main() {
    divan::main();
}

// 6×9 cm and 35 mm scans at 4000 dpi.
const ROWS: usize = 8964;
const COLS: usize = 8820;
const ROWS_35: usize = 3780;
const COLS_35: usize = 5669;

/// A plane's worth of linear samples, the shape `to_density` actually sees
fn plane(n: usize) -> Vec<u16> {
    (0..n).map(|i| (i % 65536) as u16).collect()
}

/// What the fixtures are: an LS-9000 frame at 4000 DPI
fn options() -> Options {
    Options {
        model: dust::Model::Ls9000,
        quality: dust::Quality::Normal,
        dpi: 4000,
    }
}

/// The biggest image, a 6x9 frame at 4000 DPI
#[divan::bench(args = [9440 * 14160])]
fn to_density(bencher: divan::Bencher, n: usize) {
    bencher
        .counter(ItemsCount::new(n))
        .with_inputs(|| plane(n))
        .bench_values(|samples| dust::to_density(&samples));
}

/// The real AE prescan shape for medium format: 666x333 DPI, 1494 sensor
/// pixels by 1098 stage positions, IR present. Same fixture as
/// `protocol::image::readouts::prescan` -- "as the captures deliver it"
const PRESCAN_ROWS: usize = 1494;
const PRESCAN_COLS: usize = 1098;

/// The synthetic prescan planes the calibrate bench measures
struct Planes {
    colors: Vec<Vec<u16>>,
    ir: Vec<u16>,
}

static PRESCAN: LazyLock<Planes> = LazyLock::new(|| {
    let n = PRESCAN_ROWS * PRESCAN_COLS;
    Planes {
        colors: vec![plane(n), plane(n), plane(n)],
        ir: plane(n),
    }
});

#[divan::bench]
fn calibrate(bencher: divan::Bencher) {
    bencher
        .counter(ItemsCount::new(PRESCAN_ROWS * PRESCAN_COLS))
        .with_inputs(prescan_image)
        .bench_values(|prescan| dust::calibrate(&prescan, Film::Positive));
}

fn prescan_image() -> Prescan<'static> {
    Prescan {
        red: &PRESCAN.colors[0],
        ir: &PRESCAN.ir,
        rows: PRESCAN_ROWS,
        cols: PRESCAN_COLS,
    }
}

/// Nearest-neighbor decimate, so the prescan is the shape AE really hands us
fn decimate(src: &[u16], step: usize, full_rows: usize, full_cols: usize) -> Vec<u16> {
    let (rows, cols) = (full_rows / step, full_cols / step);
    let mut out = Vec::with_capacity(rows * cols);
    for y in 0..rows {
        for x in 0..cols {
            out.push(src[y * step * full_cols + x * step]);
        }
    }
    out
}

/// splitmix64, so the synthetic 35mm frame gets index-seeded noise without
/// pulling in a `rand` dependency just for a bench fixture
fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E3779B97F4A7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

/// Mark 0.4% of pixels as dust. ICE also examines their neighbours.
fn synth_ir(n: usize) -> Vec<u16> {
    (0..n)
        .map(|i| {
            let x = splitmix(i as u64 ^ 0xA1);
            if x % 1000 < 4 {
                2000 + (splitmix(x) % 4000) as u16
            } else {
                61000 + (x % 500) as u16
            }
        })
        .collect()
}

/// A synthetic color plane: independent per-channel noise in a mid-scale
/// band, uncorrelated with `synth_ir`'s dust dips the way a real dust speck's
/// visible-channel signature is much weaker than its IR one
fn synth_color(n: usize, salt: u64) -> Vec<u16> {
    (0..n)
        .map(|i| 30000 + (splitmix(i as u64 ^ salt) % 1000) as u16)
        .collect()
}

fn frame(rows: usize, cols: usize) -> Planes {
    let n = rows * cols;
    Planes {
        colors: (0xB1..=0xB3).map(|salt| synth_color(n, salt)).collect(),
        ir: synth_ir(n),
    }
}

fn clean_frame(bencher: divan::Bencher, rows: usize, cols: usize) {
    let scan = frame(rows, cols);
    let red = decimate(&scan.colors[0], 6, rows, cols);
    let ir = decimate(&scan.ir, 6, rows, cols);
    let prescan = Prescan {
        red: &red,
        ir: &ir,
        rows: rows / 6,
        cols: cols / 6,
    };
    bencher
        .counter(ItemsCount::new(rows * cols * 4))
        .with_inputs(|| scan.colors.clone())
        .bench_values(|colors| {
            let [mut r, mut g, mut b]: [Vec<u16>; 3] = colors.try_into().unwrap();
            let cal = dust::calibrate(&prescan, Film::Positive).expect("clear film in prescan");
            dust::clean(
                [&mut r, &mut g, &mut b],
                &scan.ir,
                &cal,
                rows,
                cols,
                &options(),
            )
        });
}

#[divan::bench]
fn clean(bencher: divan::Bencher) {
    clean_frame(bencher, ROWS, COLS);
}

#[divan::bench]
fn clean_35mm(bencher: divan::Bencher) {
    clean_frame(bencher, ROWS_35, COLS_35);
}

/// Include both raster rotations in the LS-5000 timing. Set NKSCAN_DNG to
/// measure a specific RGB+IR capture instead of the generated 35 mm frame.
#[cfg(feature = "tiff-output")]
#[divan::bench(args = [dust::Quality::Normal, dust::Quality::Fine], sample_size = 1)]
fn ls5000_dng(bencher: divan::Bencher, quality: dust::Quality) {
    use nkscan::scan::hdri::{self, Scan};
    let master = if let Some(path) = std::env::var_os("NKSCAN_DNG") {
        hdri::read(std::fs::File::open(path).expect("open NKSCAN_DNG")).expect("read DNG")
    } else {
        let scan = frame(ROWS_35, COLS_35);
        Scan {
            rgb: scan.colors.try_into().unwrap(),
            ir: scan.ir,
            metadata: None,
            dimensions: (COLS_35 as u32, ROWS_35 as u32),
            dpi: 4000,
        }
    };
    let film = master.metadata.as_ref().map_or(Film::Positive, |m| m.film);
    bencher
        .counter(ItemsCount::new(master.ir.len()))
        .with_inputs(|| Scan {
            rgb: master.rgb.clone(),
            ir: master.ir.clone(),
            metadata: master.metadata.clone(),
            dimensions: master.dimensions,
            dpi: master.dpi,
        })
        .bench_local_refs(|scan| scan.clean_rgb(film, quality).unwrap());
}
