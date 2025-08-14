use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use lightningcss::printer::PrinterOptions;
use lightningcss::stylesheet::{ParserOptions, StyleSheet};

fn main() {
    // === Protobuf-kompilering ===
    prost_build::compile_protos(
        &[
            "proto/cpu_net_status.proto",
            "proto/live_data.proto",
            "proto/graph.proto",
        ],
        &["proto/"],
    )
    .expect("Failed to compile .proto files");

    // === Minificér css/style.css og skriv til templates/_inline_style.hbs ===
    let input_path = Path::new("css/style.css");
    let output_path = Path::new("templates/_inline_style.hbs");

    let mut input = String::new();
    File::open(&input_path)
        .expect("Failed to open css/style.css")
        .read_to_string(&mut input)
        .expect("Failed to read css/style.css");

    let stylesheet =
        StyleSheet::parse(&input, ParserOptions::default()).expect("Failed to parse CSS");

    let minified = stylesheet
        .to_css(PrinterOptions {
            minify: true,
            ..Default::default()
        })
        .expect("Failed to minify CSS");

    fs::create_dir_all(output_path.parent().unwrap()).ok();
    File::create(&output_path)
        .and_then(|mut f| f.write_all(minified.code.as_bytes()))
        .expect("Failed to write templates/_inline_style.hbs");
}
