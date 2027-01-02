//! 子プロセスごとに1本の匿名パイプを往復させる。標準出力はJSONの行だけ。
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

const LIMIT: u64 = 16 * 1024 * 1024;

pub(super) struct Worker {
    child: Child,
    requests: Sender<Vec<u8>>,
    replies: Receiver<io::Result<Vec<u8>>>,
}

impl Worker {
    pub(super) fn start(executable: &Path, files: &[&Path]) -> io::Result<Self> {
        let mut command = Command::new(executable.canonicalize()?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW。入力先のアプリにコンソールを開かない。
            command.creation_flags(0x08000000);
        }
        for file in files {
            command.arg(file.canonicalize()?);
        }
        let mut child = command
            .env("BLOOD_THREADS", "4")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (send, requests) = mpsc::channel::<Vec<u8>>();
        let (answers, replies) = mpsc::channel();
        let worker = Self {
            child,
            requests: send,
            replies,
        };
        thread::Builder::new()
            .name("aun-blood".into())
            .spawn(move || {
                for bytes in requests {
                    let response = (|| {
                        input.write_all(&bytes)?;
                        let mut line = Vec::new();
                        output.by_ref().take(LIMIT).read_until(b'\n', &mut line)?;
                        if line.pop() != Some(b'\n') {
                            return Err(io::ErrorKind::UnexpectedEof.into());
                        }
                        Ok(line)
                    })();
                    let failed = response.is_err();
                    if answers.send(response).is_err() || failed {
                        break;
                    }
                }
            })?;
        Ok(worker)
    }

    pub(super) fn exchange(&mut self, bytes: Vec<u8>, timeout: Duration) -> io::Result<Vec<u8>> {
        if bytes.len() as u64 > LIMIT {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.requests
            .send(bytes)
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        self.replies.recv_timeout(timeout).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
            mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
        })?
    }

    pub(super) fn request<T: DeserializeOwned>(
        &mut self,
        command: &[u8],
        arg: &impl Serialize,
        timeout: Duration,
    ) -> io::Result<T> {
        let mut input = command.to_vec();
        serde_json::to_writer(&mut input, arg)?;
        input.push(b'\n');
        Ok(serde_json::from_slice(&self.exchange(input, timeout)?)?)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
