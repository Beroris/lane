fn main() {
    // The interface draws its own widgets; the style only supplies defaults for the few built-in ones.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("the interface compiles");
}
