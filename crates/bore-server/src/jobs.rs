//! A single task per timer prevents overlapping sweeps. Database claims also
//! guard against concurrent workers in multiple server replicas.
use super::*;

pub fn start(s: &AppState) {
    let scheduler = s.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if operations::schedules::tick(&scheduler).await.is_err() {
                eprintln!("schedules: poll failed");
            }
        }
    });
    let state = s.clone();
    tokio::spawn(async move {
        loop {
            if library::expire(&state).await.is_err() {
                eprintln!("library: trash cleanup failed");
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
}
