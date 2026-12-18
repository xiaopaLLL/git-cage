use anyhow::{ensure, Result};
use std::{
    thread,
    time::{Duration, Instant},
};

pub fn wait_until(timeout: Duration, mut check: impl FnMut() -> Result<bool>) -> Result<()> {
    let start = Instant::now();
    loop {
        if check()? {
            return Ok(());
        }
        ensure!(start.elapsed() < timeout, "condition timed out");
        thread::sleep(Duration::from_millis(20));
    }
}
