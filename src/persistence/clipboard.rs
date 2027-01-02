use relm4::gtk::gdk::prelude::DisplayExt;
use relm4::gtk::gdk::Display;

pub fn copy(text: &str) -> anyhow::Result<()> {
    let display = Display::default().ok_or_else(|| anyhow::anyhow!("No display available"))?;
    let clipboard = display.clipboard();
    clipboard.set_text(text);
    Ok(())
}
