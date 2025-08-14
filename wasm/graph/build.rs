fn main() {
    prost_build::compile_protos(&["../../proto/graph.proto"], &["../../proto"]).unwrap();
}
