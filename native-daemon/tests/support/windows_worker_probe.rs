fn main() -> std::io::Result<()> {
    let marker = std::env::current_exe()?.with_file_name("worker-started");
    std::fs::write(marker, b"ran")
}
