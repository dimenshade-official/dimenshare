//! Shows the home screen without any network, to try it out:
//! `cargo run -p dimenshare-ui --example home`

use dimenshare_decoder::create_device;
use dimenshare_ui::{Network, Options, Renderer, Status, Window, WindowEvent, system_language};

fn main() {
    let (window, remote) = Window::new(Options {
        name: "Dimenshare".into(),
        name_limit: 50,
        language: system_language(),
    })
    .unwrap();
    remote.set_network(Some(Network {
        address: [192, 168, 1, 20].into(),
        prefix: 24,
    }));
    remote.set_status(Status::Ready);
    remote.reveal();

    let mut renderer = None;
    window
        .run(|event| match event {
            WindowEvent::Opened(target) => {
                renderer = Some(Renderer::new(target, &create_device().unwrap()).unwrap());
            }
            WindowEvent::Home(frame) => {
                if let Some(renderer) = &mut renderer {
                    renderer.show_home(&frame).unwrap();
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut renderer {
                    renderer.resize(size).unwrap();
                }
            }
            other => println!("{other:?}"),
        })
        .unwrap();
}
