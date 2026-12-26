#[tokio::main]
async fn main() {
    let command = std::env::args().nth(1);
    if command.as_deref() == Some("--browser-mcp") {
        if let Err(error) = talos_base::run_browser_mcp().await {
            eprintln!("Browser MCP failed: {}", error.to_api_error().message);
            std::process::exit(1);
        }
        return;
    }
    if talos_base::should_print_version(command.as_deref()) {
        println!("talos-server {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if talos_base::should_print_help(command.as_deref()) {
        print_help();
        return;
    }
    if let Some(command) = command {
        eprintln!("unknown talos-server argument: {command}");
        print_help();
        std::process::exit(2);
    }

    let _home = match talos_base::LocalProduct::Server.enter().await {
        Ok(talos_base::ClientAccess::Granted(lease)) => lease,
        Ok(
            talos_base::ClientAccess::RequiresVersion(version)
            | talos_base::ClientAccess::RequiresHostUpgrade(version),
        ) => {
            eprintln!("This data directory requires Talos Server {version} or later.");
            std::process::exit(78);
        }
        Ok(talos_base::ClientAccess::Busy(version)) => {
            eprintln!("Stop Talos {version} before upgrading this data directory.");
            std::process::exit(78);
        }
        Err(error) => talos_base::exit_with_error("Server startup failed", error),
    };
    if let Err(error) = talos_base::run_server().await {
        talos_base::exit_with_error("talos-server error", error);
    }
}

fn print_help() {
    println!(
        "Talos Server {}\n\nUsage:\n  talos-server\n  talos-server --version\n  talos-server --help",
        env!("CARGO_PKG_VERSION")
    );
}
