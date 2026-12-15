use super::run;
use crate::cli::{ConvertHdri, Ice};
use nkscan::scan::profile::Film;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};
use tempfile::tempdir;
use tiff::{
    decoder::{Decoder, DecodingResult, ifd::Value},
    encoder::{
        TiffEncoder,
        colortype::{Gray16, RGB16},
    },
    tags::Tag,
};

const RGB: [u16; 18] = [
    1, 200, 300, 400, 500, 600, 0, 0, 0, 15, 32768, 65535, 900, 800, 700, 0, 0, 0,
];

fn write_fixture(path: &Path, include_ir: bool) {
    let mut tiff = TiffEncoder::new(File::create_new(path).unwrap()).unwrap();
    let mut child = tiff.extra_directory().unwrap();
    let strip = child.write_data(&RGB[..]).unwrap() as u32;
    child.write_tag(Tag::ImageWidth, 3u32).unwrap();
    child.write_tag(Tag::ImageLength, 2u32).unwrap();
    child
        .write_tag(Tag::PhotometricInterpretation, 34892u16)
        .unwrap();
    child.write_tag(Tag::SamplesPerPixel, 3u16).unwrap();
    child
        .write_tag(Tag::BitsPerSample, &[16u16; 3][..])
        .unwrap();
    child.write_tag(Tag::RowsPerStrip, 2u32).unwrap();
    child.write_tag(Tag::StripOffsets, strip).unwrap();
    child.write_tag(Tag::StripByteCounts, 36u32).unwrap();
    let raw = child.finish_with_offsets().unwrap();

    let mut preview = tiff.new_image::<RGB16>(1, 1).unwrap();
    preview
        .encoder()
        .write_tag(Tag::SubIfd, raw.offset)
        .unwrap();
    preview
        .encoder()
        .write_tag(
            Tag::Unknown(700),
            &b"<rdf:Description Silverfast:ScanRes='4000'/>"[..],
        )
        .unwrap();
    preview.write_data(&[17; 3]).unwrap();
    if include_ir {
        let mut ir = tiff.new_image::<Gray16>(3, 2).unwrap();
        ir.encoder().write_tag(Tag::NewSubfileType, 4u32).unwrap();
        ir.write_data(&[30000; 6]).unwrap();
    }
}

fn args(input: PathBuf, output_dir: PathBuf) -> ConvertHdri {
    ConvertHdri {
        input,
        output_dir,
        film: Some(Film::Negative),
        ice: Some(Ice::Off),
        gamma: Some(1.0),
    }
}

#[test]
fn converts_a_folder_and_preserves_samples_and_existing_files() {
    let dir = tempdir().unwrap();
    let roll = dir.path().join("roll");
    fs::create_dir(&roll).unwrap();
    let source = roll.join("Frame 1.DNG");
    write_fixture(&source, true);
    assert!(nkscan::scan::hdri::has_silverfast_capture_dpi(File::open(&source).unwrap()).unwrap());
    fs::write(roll.join("notes.txt"), b"not a scan").unwrap();
    let original = fs::read(&source).unwrap();

    let output_dir = dir.path().join("tiffs");
    run(args(roll.clone(), output_dir.clone())).unwrap();
    let output = output_dir.join("Frame 1.tiff");
    let encoded = fs::read(&output).unwrap();
    let mut tiff = Decoder::new(std::io::Cursor::new(&encoded)).unwrap();
    assert_eq!(tiff.dimensions().unwrap(), (3, 2));
    assert_eq!(
        tiff.get_tag(Tag::XResolution).unwrap(),
        Value::Rational(4000, 1)
    );
    assert_eq!(
        tiff.get_tag(Tag::YResolution).unwrap(),
        Value::Rational(4000, 1)
    );
    assert_eq!(tiff.get_tag_u32(Tag::ResolutionUnit).unwrap(), 2);
    let DecodingResult::U16(samples) = tiff.read_image().unwrap() else {
        panic!("expected a 16-bit TIFF");
    };
    assert_eq!(samples, RGB);
    let err = run(args(roll, output_dir)).unwrap_err();
    assert!(err.to_string().contains("output already exists"));
    assert_eq!(fs::read(output).unwrap(), encoded);
    assert_eq!(fs::read(source).unwrap(), original);
}

#[test]
fn kodachrome_ignores_requested_ice_and_preserves_rgb() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("Frame 1.dng");
    write_fixture(&source, true);
    let mut job = args(source, dir.path().to_owned());
    job.film = Some(Film::Kodachrome);
    job.ice = Some(Ice::Fine);
    run(job).unwrap();
    let mut tiff = Decoder::new(File::open(dir.path().join("Frame 1.tiff")).unwrap()).unwrap();
    let DecodingResult::U16(samples) = tiff.read_image().unwrap() else {
        panic!("expected a 16-bit TIFF");
    };
    assert_eq!(samples, RGB);
}

#[test]
fn rejects_a_dng_without_matching_infrared() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("RGB only.dng");
    write_fixture(&source, false);
    let output_dir = dir.path().join("tiffs");
    let err = run(args(source, output_dir.clone())).unwrap_err();
    assert!(format!("{err:#}").contains("missing infrared image with the same dimensions as RGB"));
    assert_eq!(fs::read_dir(output_dir).unwrap().count(), 0);
}

#[test]
fn preserves_the_master_preview_colour_without_changing_rgb() {
    use nkscan::{
        protocol::{decode::Samples, image::Layout},
        scan::{
            hdri::{self, Metadata, PreviewGain, TiffGamma, TiffPreview},
            pass::Pass,
        },
    };

    let dir = tempdir().unwrap();
    let source = dir.path().join("scanned.dng");
    let output_dir = dir.path().join("tiffs");
    let pass = Pass {
        layout: Layout::single_line(2, 3, vec![1, 2, 3]),
        rows: 2,
        cols: 3,
        complete: true,
        blocks: 3,
        cooperation: Vec::new(),
    };
    let samples = Samples {
        colors: (0..3)
            .map(|channel| RGB.iter().skip(channel).step_by(3).copied().collect())
            .collect(),
        ir: Some(vec![30000; 6]),
    };
    let metadata = Metadata {
        model: nkscan::protocol::model::Model::Ls5000,
        film: Film::Negative,
        ice: None,
        calibration: None,
        gamma: TiffGamma::Linear,
        crop: [0, 0, 3, 2],
    };
    let gain = PreviewGain::new([0.8, 0.56, 0.44]);
    hdri::write_capture_with_preview_gain(&source, &pass, &samples, &metadata, gain).unwrap();
    run(args(source, output_dir.clone())).unwrap();
    let mut tiff = Decoder::new(File::open(output_dir.join("scanned.tiff")).unwrap()).unwrap();
    let description = tiff.get_tag_ascii_string(Tag::ImageDescription).unwrap();
    assert_eq!(
        TiffPreview::from_description(&description),
        Some(TiffPreview {
            gamma: TiffGamma::Linear,
            gain
        })
    );
    assert!(matches!(tiff.read_image().unwrap(), DecodingResult::U16(rgb) if rgb == RGB));
}
