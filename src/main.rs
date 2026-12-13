mod api;
mod chat;
mod cluster;
mod gui;
mod hardware;
mod mcp;
mod runner;
mod sd_format;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    match arguments.next().as_deref() {
        Some("--api") => {
            let port = arguments
                .next()
                .map(|value| value.parse::<u16>())
                .transpose()?
                .unwrap_or(api::DEFAULT_API_PORT);
            if arguments.next().is_some() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Usage: stanbeyond-ai-appliance [--api [PORT] | --mcp]",
                )
                .into());
            }
            api::serve(port).map_err(|error| std::io::Error::other(error.to_string()))?;
            Ok(())
        }
        Some("--mcp") => {
            if arguments.next().is_some() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Usage: stanbeyond-ai-appliance [--api [PORT] | --mcp]",
                )
                .into());
            }
            mcp::serve().map_err(|error| std::io::Error::other(error.to_string()))?;
            Ok(())
        }
        Some("--help") | Some("-h") => {
            println!("Usage: stanbeyond-ai-appliance [--api [PORT] | --mcp]");
            println!("Without arguments, start the graphical appliance console.");
            println!(
                "AI inference is served by the Synthexis runner (seedcore-lab --serve, default http://127.0.0.1:8765; override with STANBEYOND_SYNTHEXIS_URL, loopback only)."
            );
            println!(
                "--api starts the JSON API on 127.0.0.1:PORT (default {0}).",
                api::DEFAULT_API_PORT
            );
            println!("--mcp starts an optional MCP server over stdio (no network listener).");
            println!(
                "USB cluster: a usable Android device over wired ADB runs the Synthexis runner ephemerally (adb forward tcp:18765); generation-capable models prefer a healthy node, orion-synthexis-pseudo stays local unless the local runner is down. Mock/dev node: STANBEYOND_CLUSTER_NODE_URL (loopback only, labelled mock)."
            );
            Ok(())
        }
        Some(argument) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("Unknown argument {argument:?}. Use --help for usage."),
        )
        .into()),
        None => {
            let options = eframe::NativeOptions {
                viewport: eframe::egui::ViewportBuilder::default()
                    .with_inner_size([1060.0, 820.0])
                    .with_min_inner_size([760.0, 600.0]),
                ..Default::default()
            };
            eframe::run_native(
                "AI Appliance Console",
                options,
                Box::new(|_creation_context| Ok(Box::new(gui::ApplianceApp::default()))),
            )?;
            Ok(())
        }
    }
}
