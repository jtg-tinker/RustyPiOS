fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_include_paths(vec![rros_theme::UI_DIR.into()]);
    slint_build::compile_with_config("ui/panel.slint", config).unwrap();
}
