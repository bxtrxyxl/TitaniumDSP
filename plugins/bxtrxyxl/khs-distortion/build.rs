fn main() {
    println!("cargo:rerun-if-changed=ui");
    ui_oled::compile("ui/main.slint").expect("slint compile (khs-distortion)");
}
