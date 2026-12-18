//! Manual trim: cargo run -p pirouette-core --example trim -- in.mp4 out.mp4 START END
use pirouette_core::mp4::{self, TrimRange};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() != 4 {
        eprintln!("usage: trim IN.mp4 OUT.mp4 START_SECS END_SECS");
        std::process::exit(2);
    }
    let (start, end) = match (a[2].parse::<f64>(), a[3].parse::<f64>()) {
        (Ok(s), Ok(e)) => (s, e),
        _ => {
            eprintln!("START and END must be numbers (seconds)");
            std::process::exit(2);
        }
    };
    let (input, output) = (Path::new(&a[0]), Path::new(&a[1]));
    match mp4::probe(input) {
        Ok(p) => println!(
            "input: {:.3}s {}x{} {:.2} fps, {} audio, {} keyframes",
            p.duration_secs, p.width, p.height, p.fps, p.audio_tracks, p.keyframes.len()
        ),
        Err(e) => {
            eprintln!("probe failed: {e}");
            std::process::exit(1);
        }
    }
    let range = TrimRange { start, end };
    if let Ok(est) = mp4::estimate_size(input, range) {
        println!("estimated size: {est} bytes");
    }
    match mp4::trim(input, output, range) {
        Ok(r) => println!("kept {:.3}s .. {:.3}s, wrote {} bytes to {}", r.start, r.end, r.size, output.display()),
        Err(e) => {
            eprintln!("trim failed: {e}");
            std::process::exit(1);
        }
    }
}
