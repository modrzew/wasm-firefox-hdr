//! Native command-line converter, for testing and for producing reference files.
//!
//!   cargo run --release --example convert -- photo.jpg out.mp4 [options]
//!
//! The input is a gain-map JPEG or an HDR AVIF (which is only re-wrapped; of the options only
//! --duration applies to it).
//!
//! Options: --sdr-white NITS  --max-headroom STOPS  --gamma22  --max-long-edge PIXELS
//!          --max-pixels N  --quantizer Q  --speed S  --still  --clli  --duration MS
//!          --dump-yuv FILE   (also write the frame before encoding, as raw yuv420p10le)
use wasm_firefox_hdr::convert::{Options, convert, prepare};
use wasm_firefox_hdr::render::BaseTransfer;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut options = Options::default();
    let mut paths = Vec::new();
    let mut dump = None;
    let mut i = 0;
    let value = |i: &mut usize| -> String {
        *i += 1;
        args.get(*i)
            .unwrap_or_else(|| panic!("{} needs a value", args[*i - 1]))
            .clone()
    };
    while i < args.len() {
        match args[i].as_str() {
            "--sdr-white" => options.sdr_white_nits = value(&mut i).parse().unwrap(),
            "--max-headroom" => options.max_headroom = Some(value(&mut i).parse().unwrap()),
            "--gamma22" => options.base_transfer = BaseTransfer::Gamma22,
            "--max-long-edge" => options.max_long_edge = value(&mut i).parse().unwrap(),
            "--max-pixels" => options.max_pixels = value(&mut i).parse().unwrap(),
            "--quantizer" => options.quantizer = value(&mut i).parse().unwrap(),
            "--speed" => options.speed = value(&mut i).parse().unwrap(),
            "--still" => options.still_picture = true,
            "--clli" => options.content_light_level = true,
            "--duration" => options.duration_ms = value(&mut i).parse().unwrap(),
            "--dump-yuv" => dump = Some(value(&mut i)),
            other => paths.push(other.to_string()),
        }
        i += 1;
    }
    let [input, output] = paths.as_slice() else {
        eprintln!("usage: convert <input.jpg> <output.mp4> [options]");
        std::process::exit(2);
    };
    let file = std::fs::read(input).unwrap_or_else(|e| panic!("cannot read {input}: {e}"));
    if let Some(path) = dump {
        match prepare(&file, &options) {
            Ok(prepared) => {
                let planes = &prepared.planes;
                let bytes: Vec<u8> = planes
                    .y
                    .iter()
                    .chain(&planes.u)
                    .chain(&planes.v)
                    .flat_map(|s| s.to_le_bytes())
                    .collect();
                std::fs::write(&path, bytes).unwrap();
            }
            Err(error) => {
                eprintln!("error [{}]: {}", error.kind.code(), error);
                std::process::exit(1);
            }
        }
    }
    match convert(&file, &options) {
        Ok(result) => {
            std::fs::write(output, &result.mp4).unwrap();
            println!("{}", result.info_json);
            eprintln!("wrote {} ({} bytes)", output, result.mp4.len());
        }
        Err(error) => {
            eprintln!("error [{}]: {}", error.kind.code(), error);
            std::process::exit(1);
        }
    }
}
