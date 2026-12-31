//! Encode content once, render a QR symbol, and write the CPU frame for scanning.
use irui::prelude::*;
use irui::qr::QrCode;
struct Demo;
impl Program for Demo {
    type Model = QrCode;
    type Msg = ();
    fn update(_: &mut QrCode, _: ()) -> Task<()> {
        Task::none()
    }
    fn view(code: &mut QrCode, ui: &mut Ui<'_, ()>) {
        ui.qr_code(code, Style::default().size(240.0, 240.0));
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let code = QrCode::encode_text(
        "https://example.com/irui-offline-qr",
        "Scan the IRUI example link",
    )?;
    let mut app = App::<Demo>::new(code, Size::new(280.0, 280.0));
    app.frame(&FrameInput::default());
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "target/qr-code.ppm".into());
    app.write_ppm(&path)?;
    println!("QR frame: {path}");
    Ok(())
}
