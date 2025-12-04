use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    // Check if dstack socket exists
    if !std::path::Path::new("/var/run/dstack.sock").exists() {
        eprintln!("dstack socket not found");
        return ExitCode::FAILURE;
    }

    // Check if Lumina database exists (indicates successful startup)
    let data_path =
        std::env::var("DATA_PATH").unwrap_or_else(|_| "/app/data/lumina.redb".to_string());

    if !std::path::Path::new(&data_path).exists() {
        eprintln!("Lumina database not found");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
