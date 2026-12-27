//! Every leased operation owns a child `bore-host stdio`. Only the child
//! receives workspace data. The device ticket and pairing key stay here.
use super::*;
use std::{env, io::Cursor, process::Stdio};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    task::JoinSet,
};

const CHUNK: usize = 64 << 10;
const MAX: usize = 32 << 20;

struct Pipes(ChildStdin, BufReader<ChildStdout>);
impl Pipes {
    async fn exchange(&mut self, input: Vec<u8>) -> Result<Vec<u8>> {
        ensure!(
            !input.contains(&b'\n')
                && !input.contains(&b'\r')
                && serde_json::from_slice::<Value>(&input)?.is_object(),
            "invalid_frame"
        );
        self.0.write_all(&input).await?;
        self.0.write_all(b"\n").await?;
        self.0.flush().await?;
        let mut output = Vec::new();
        (&mut self.1)
            .take((MAX + 2) as u64)
            .read_until(b'\n', &mut output)
            .await?;
        ensure!(
            output.pop() == Some(b'\n')
                && output.len() <= MAX
                && serde_json::from_slice::<Value>(&output)?.is_object(),
            "invalid_output"
        );
        Ok(output)
    }
}

pub(super) struct Agent {
    pub grant: String,
    version: u64,
    operation: String,
    seq: u64,
    input: Vec<u8>,
    output: Cursor<Vec<u8>>,
    child: Child,
    io: Option<Pipes>,
    task: JoinSet<(Value, Pipes, Result<Vec<u8>>)>,
    #[cfg(windows)]
    _job: job::Job,
}
impl Agent {
    pub fn open(scope: &Scope, request: &Value) -> Result<Self> {
        let grant = identifier(request, "grantId")?.to_owned();
        let operation = identifier(request, "operationId")?.to_owned();
        let version = request["grantVersion"]
            .as_u64()
            .context("invalid_version")?;
        ensure!(request["seq"] == 0, "invalid_sequence");
        let root = scope.workdir(&grant, version)?;
        let mut process = Command::new(env::current_exe()?);
        process
            .arg("stdio")
            .current_dir(root)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for key in [
            "BORE_HOST_MCP_CONFIG",
            "BORE_MODEL_BASE_URL",
            "BORE_MODEL_NAME",
            "BORE_MODEL_KEY",
            "HOME",
            "PATH",
            "LANG",
            "LC_ALL",
            "USER",
            "LOGNAME",
            "SHELL",
            "TMPDIR",
            "SystemRoot",
            "ComSpec",
            "PATHEXT",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
        ] {
            if let Some(value) = env::var_os(key) {
                process.env(key, value);
            }
        }
        #[cfg(unix)]
        process.process_group(0);
        let mut child = process.spawn()?;
        #[cfg(windows)]
        let job = job::Job::attach(&child)?;
        let io = Pipes(
            child.stdin.take().context("stdio_unavailable")?,
            BufReader::new(child.stdout.take().context("stdio_unavailable")?),
        );
        Ok(Self {
            grant,
            version,
            operation,
            seq: 1,
            input: vec![],
            output: Cursor::default(),
            child,
            io: Some(io),
            task: JoinSet::new(),
            #[cfg(windows)]
            _job: job,
        })
    }
    pub async fn stop(&mut self) {
        self.task.shutdown().await;
        self.io.take();
        // Let stdio drop each tool's process group first. Escalate only for
        // a stuck host. On Windows the job owns the entire process tree.
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
            if timeout(Duration::from_secs(2), self.child.wait())
                .await
                .is_ok()
            {
                return;
            }
        }
        let _ = self.child.kill().await;
    }
    pub fn matches(&self, q: &Value) -> bool {
        q["grantId"] == self.grant
            && q["grantVersion"] == self.version
            && q["operationId"] == self.operation
    }
    pub fn frame(&mut self, scope: &Scope, v: &Value) -> Result<Option<Value>> {
        let q = &v["agentRequest"];
        scope.active(&self.grant, self.version, false)?;
        ensure!(
            self.matches(q) && q["seq"] == self.seq && self.task.is_empty(),
            "invalid_sequence"
        );
        self.seq = self.seq.checked_add(1).context("invalid_sequence")?;
        if q["op"] == "pull" {
            ensure!(!self.output.get_ref().is_empty(), "invalid_pull");
            return Ok(Some(self.chunk()));
        }
        ensure!(
            q["op"] == "write" && self.output.get_ref().is_empty(),
            "invalid_operation"
        );
        let data = string(q, "data")?;
        ensure!(
            !data.is_empty() && data.len() <= CHUNK.div_ceil(3) * 4,
            "invalid_chunk"
        );
        let bytes = B64.decode(data)?;
        ensure!(
            bytes.len() <= CHUNK && self.input.len() + bytes.len() <= MAX,
            "frame_too_large"
        );
        self.input.extend_from_slice(&bytes);
        if !q["final"].as_bool().context("invalid_chunk")? {
            return Ok(Some(json!({})));
        }
        let mut pipes = self.io.take().context("device_busy")?;
        let input = std::mem::take(&mut self.input);
        let request = v.clone();
        self.task.spawn(async move {
            let output = pipes.exchange(input).await;
            (request, pipes, output)
        });
        Ok(None)
    }
    fn chunk(&mut self) -> Value {
        let start = self.output.position() as usize;
        let end = (start + CHUNK).min(self.output.get_ref().len());
        let data = B64.encode(&self.output.get_ref()[start..end]);
        let more = end < self.output.get_ref().len();
        if more {
            self.output.set_position(end as u64)
        } else {
            self.output = Cursor::default()
        }
        json!({"data":data,"more":more})
    }

    pub async fn result(current: &mut Option<Self>) -> Result<(Value, Value)> {
        let Some(host) = current.as_mut().filter(|a| !a.task.is_empty()) else {
            return std::future::pending().await;
        };
        let (request, pipes, output) = host.task.join_next().await.context("agent_closed")??;
        host.io = Some(pipes);
        host.output = Cursor::new(output?);
        Ok((request, host.chunk()))
    }
}

#[cfg(windows)]
mod job {
    use super::*;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::*,
    };
    pub(super) struct Job(HANDLE);
    impl Job {
        pub(super) fn attach(child: &Child) -> Result<Self> {
            let handle = child.raw_handle().context("agent_unavailable")?;
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                ensure!(!job.is_null(), "agent_unavailable");
                let job = Self(job);
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                ensure!(
                    SetInformationJobObject(
                        job.0,
                        JobObjectExtendedLimitInformation,
                        (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                        std::mem::size_of_val(&info) as u32
                    ) != 0
                        && AssignProcessToJobObject(job.0, handle as HANDLE) != 0,
                    "agent_unavailable"
                );
                Ok(job)
            }
        }
    }
    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
