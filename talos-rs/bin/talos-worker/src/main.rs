#[tokio::main]
async fn main() {
    let command = std::env::args().nth(1);
    if command.as_deref() == Some("--browser-mcp") {
        if let Err(error) = talos_worker::run_browser_mcp().await {
            eprintln!("Browser MCP failed: {}", error.to_api_error().message);
            std::process::exit(1);
        }
        return;
    }
    if matches!(command.as_deref(), Some("--version" | "-V" | "version")) {
        println!("talos-worker {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if matches!(command.as_deref(), Some("--help" | "-h" | "help")) {
        print_help();
        return;
    }
    let result = match command.as_deref() {
        None => talos_worker::run_standalone().await,
        Some("--personal") if std::env::args().len() == 2 => talos_worker::run_personal().await,
        Some("--setup") if std::env::args().len() == 2 => {
            use std::io::Read;
            let mut input = String::new();
            if std::io::stdin()
                .take(45)
                .read_to_string(&mut input)
                .is_err()
            {
                eprintln!("Could not read the one-time Worker code.");
                std::process::exit(2);
            }
            match talos_worker::setup_personal(&input).await {
                Ok(true) => Ok(()),
                // A fresh installation needs a code from the installer terminal.
                Ok(false) => std::process::exit(3),
                Err(error) => Err(error),
            }
        }
        _ => {
            eprintln!("Invalid talos-worker arguments");
            print_help();
            std::process::exit(2);
        }
    };
    if let Err(error) = result {
        eprintln!("talos-worker error: {}", error.to_api_error().message);
        std::process::exit(1);
    }
}

fn print_help() {
    println!(
        "Talos Worker {}\n\nUsage:\n  talos-worker\n  talos-worker --personal\n  talos-worker --setup      Check identity or register from stdin, then exit\n  talos-worker --version\n  talos-worker --help",
        env!("CARGO_PKG_VERSION")
    );
}
