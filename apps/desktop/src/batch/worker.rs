//! Worker conversion stages.

use super::*;

/// Entry point for `eqntide-desktop --batch-worker`: processes one file at a time
/// (multi-threaded inside each file) and exits so the OS reclaims 100% of memory.
pub(crate) fn run_worker_stdio() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = std::io::stdin();
    let mut first_line = String::new();
    let bytes_read = stdin.read_line(&mut first_line)?;
    if bytes_read == 0 || first_line.trim().is_empty() {
        return Ok(());
    }
    let req: WorkerRequest = serde_json::from_str(&first_line)?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_reader = Arc::clone(&stop);

    // `std::io::Stdin` already owns its internal BufReader, so sharing it directly
    // preserves any bytes already buffered after the request line (such as "stop\n").
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    stop_reader.store(true, Ordering::Relaxed);
                    break;
                }
                Ok(_) if line.trim().eq_ignore_ascii_case("stop") => {
                    stop_reader.store(true, Ordering::Relaxed);
                    break;
                }
                Ok(_) => {}
            }
        }
    });

    let stdout = std::io::stdout();
    let writer = std::io::BufWriter::new(stdout.lock());
    execute_worker_request(&req, writer, &stop);
    Ok(())
}
