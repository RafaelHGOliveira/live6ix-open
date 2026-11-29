//! Bumping `repaint` dirties the whole window (window.rs `on_paint`): Slint's software renderer
//! then draws every pixel again, not only what changed since its last frame.
use screen_share::window::AppWindow;
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, PlatformError};
use std::rc::Rc;

const SIZE: PhysicalSize = PhysicalSize::new(360, 320);

struct OneWindow(Rc<MinimalSoftwareWindow>);

impl Platform for OneWindow {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

#[test]
fn repaint_dirties_the_whole_window() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(OneWindow(window.clone()))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("show");
    window.set_size(SIZE);
    let mut buffer = vec![PremultipliedRgbaColor::default(); (SIZE.width * SIZE.height) as usize];
    // The rectangles one frame drew (position, size); none when nothing was dirty.
    let mut frame = || {
        let mut drawn = Vec::new();
        window.draw_if_needed(|renderer| drawn = renderer.render(&mut buffer, SIZE.width as usize).iter().map(|(p, s)| (p.x, p.y, s.width, s.height)).collect::<Vec<_>>());
        drawn
    };
    let whole = vec![(0, 0, SIZE.width, SIZE.height)];
    assert_eq!(frame(), whole, "the first frame draws everything");
    assert!(frame().is_empty(), "nothing changed, nothing drawn");
    app.set_repaint(app.get_repaint() + 1);
    assert_eq!(frame(), whole, "repaint draws everything again");
}
