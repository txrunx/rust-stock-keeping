//! QR codes as pictures: SVG for print, PNG for everything else.

use crate::error::{AppError, Result};
use qrcodegen::{QrCode, QrCodeEcc};

/// Empty squares around the code. Scanners need them.
const EDGE: i32 = 4;

/// Medium correction: the code still works with some dirt or a scratch.
fn code(text: &str) -> Result<QrCode> {
    QrCode::encode_text(text, QrCodeEcc::Medium).map_err(AppError::internal)
}

pub fn svg(text: &str) -> Result<String> {
    let code = code(text)?;
    let size = code.size() + 2 * EDGE;
    let mut dark = String::new();
    for y in 0..code.size() {
        for x in (0..code.size()).filter(|x| code.get_module(*x, y)) {
            dark += &format!("M{},{}h1v1h-1z", x + EDGE, y + EDGE);
        }
    }
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" shape-rendering=\"crispEdges\">\
         <path fill=\"#fff\" d=\"M0,0h{size}v{size}H0z\"/><path d=\"{dark}\"/></svg>"
    ))
}

