mod app;
mod color;
mod export;
mod model;
mod render;

use eframe::egui;

fn main() {
    // Headless: `gradient --render project.json out.png [--16bit]`
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--render") {
        std::process::exit(headless(&args[2..]));
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Gradient")
            .with_app_id("gradient-rs")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([800.0, 500.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    if let Err(e) = eframe::run_native("Gradient", options, Box::new(|cc| Ok(Box::new(app::App::new(cc))))) {
        eprintln!("gradient: {e}");
        std::process::exit(1);
    }
}

fn headless(args: &[String]) -> i32 {
    let (Some(input), Some(output)) = (args.first(), args.get(1)) else {
        eprintln!("usage: gradient --render <project.json> <out.png> [--16bit]");
        return 2;
    };
    let depth = if args.iter().any(|a| a == "--16bit") { render::Depth::Sixteen } else { render::Depth::Eight };
    let result = export::load_project(input.as_ref()).and_then(|doc| {
        let data = render::render(&doc, doc.width, doc.height, depth, None);
        export::write_png(output.as_ref(), doc.width, doc.height, depth, &data)
    });
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("gradient: {e}");
            1
        }
    }
}
