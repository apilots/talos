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
        println!("app-server {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if talos_base::should_print_help(command.as_deref()) {
        print_help();
        return;
    }
    let product = match command.as_deref() {
        Some("--desktop-host") => talos_base::LocalProduct::Desktop,
        None => talos_base::LocalProduct::AppServer,
        Some(other) => {
            eprintln!("unknown app-server argument: {other}");
            print_help();
            std::process::exit(2);
        }
    };

    // Keep the shared-home lease until the app server has drained.
    let _home = match product.enter().await {
        Ok(talos_base::ClientAccess::Granted(lease)) => lease,
        Ok(talos_base::ClientAccess::RequiresHostUpgrade(version)) => {
            eprintln!("Start Desktop or Server {version} to complete the pending upgrade.");
            std::process::exit(78);
        }
        Ok(talos_base::ClientAccess::RequiresVersion(version)) => {
            eprintln!("TALOS_DESKTOP_REQUIRED_VERSION={version}");
            std::process::exit(78);
        }
        Ok(talos_base::ClientAccess::Busy(version)) => {
            eprintln!("TALOS_DESKTOP_BUSY_VERSION={version}");
            std::process::exit(78);
        }
        Err(error) => talos_base::exit_with_error("Desktop startup failed", error),
    };
    if let Err(error) = talos_base::run_app_server(product).await {
        talos_base::exit_with_error("app-server error", error);
    }
}

fn print_help() {
    println!(
        "App Server {}\n\nUsage:\n  app-server\n  app-server --version\n  app-server --help",
        env!("CARGO_PKG_VERSION")
    );
}
