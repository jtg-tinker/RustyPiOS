slint::include_modules!();

pub const PANEL_APP_ID: &str = "org.rros.Panel";

fn main() -> Result<(), slint::PlatformError> {
    slint::set_xdg_app_id(PANEL_APP_ID)?;
    let panel = Panel::new()?;
    panel.set_clock("--:--".into());
    panel.on_launcher_clicked(|| eprintln!("launcher: not implemented yet"));
    panel.run()
}
