//! 小型AIモデルを読み込み、開いているすべてのアプリのaunに答える。サインインしたときに起動する。
#![windows_subsystem = "windows"]

use std::error::Error;
use std::sync::{Mutex, PoisonError};
use std::{env, fs};

use aun::Rescorer;
use aun_windows::model::{MODEL_FILE, pipe_name, serve};

fn main() -> Result<(), Box<dyn Error>> {
    let model = env::current_exe()?.with_file_name(MODEL_FILE);
    // 計算は、もともと複数のスレッドに分ける。問い合わせは1つずつ処理する。
    let rescorer = Mutex::new(Rescorer::parse(&fs::read(model)?)?);
    serve(&pipe_name()?, |comparison| {
        let rescorer = rescorer.lock().unwrap_or_else(PoisonError::into_inner);
        rescorer.compare(comparison)
    })?;
    Ok(())
}
