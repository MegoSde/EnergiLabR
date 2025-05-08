fn main() {
    prost_build::compile_protos(&["../../proto/live_data.proto"], &["../../proto"]).unwrap();
}

