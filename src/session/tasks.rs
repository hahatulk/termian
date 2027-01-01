use super::{ChannelMsg, Channels, Handle, Verifier};
use futures::channel::oneshot;
use std::time::Duration;

#[derive(Default, Debug)]
pub struct Execution {
    pub stdout: String,
    pub stderr: String,
    pub status: Option<u32>,
}

pub type TaskResult<T> = oneshot::Receiver<Result<T, String>>;

async fn execute(handle: &Handle<Verifier>, command: String, seconds: u64) -> Result<Execution, String> {
    tokio::time::timeout(Duration::from_secs(seconds), async {
        let mut channel = handle.channel_open_session().await.map_err(|e| e.to_string())?;
        channel.exec(true, command).await.map_err(|e| e.to_string())?;
        channel.eof().await.map_err(|e| e.to_string())?;
        let (mut out, mut err, mut status) = (Vec::new(), Vec::new(), None);
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => out.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, .. } => err.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::Close => break,
                _ => {}
            }
            if out.len() + err.len() > 1024 * 1024 {
                return Err("Output exceeded 1 MiB. Check the command status on the server.".into());
            }
        }
        Ok(Execution {
            stdout: String::from_utf8_lossy(&out).into_owned(),
            stderr: String::from_utf8_lossy(&err).into_owned(),
            status,
        })
    })
    .await
    .map_err(|_| "Timed out. Check the command status on the server.")?
}

impl Channels {
    pub fn execute(&self, command: String) -> TaskResult<Execution> {
        let (tx, rx) = oneshot::channel();
        self.spawn(Box::new(move |handle, _| {
            Box::pin(async move {
                let _ = tx.send(execute(&handle, command, 120).await);
            })
        }));
        rx
    }

    #[cfg(not(target_os = "android"))]

    pub fn direct(&self, endpoint: crate::sftp_queue::Endpoint, paths: Vec<(String, String)>) -> TaskResult<usize> {
        let (tx, rx) = oneshot::channel();
        self.spawn(Box::new(move|handle,_|Box::pin(async move{
            let result=async{
                if !super::route::valid_hostname(&endpoint.host)|| !super::route::valid_username(&endpoint.username) ||endpoint.port==0{return Err("Invalid SSH destination.".into())}
                let ssh=format!("ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes -o PreferredAuthentications=publickey -o ConnectTimeout=15 -o ForwardAgent=no -p {} -l {} -- {}",endpoint.port,quote(&endpoint.username),quote(&endpoint.host));
                let check=execute(&handle,format!("{ssh} true"),30).await?;
                if check.status!=Some(0){return Err(format!("Check SSH key access and known_hosts on the source server. {}",check.stderr))}
                for (src,dst) in &paths{
                    let script=direct_command(&ssh,src,dst)?;
                    let execution=execute(&handle,script,86400).await?;
                    if execution.status!=Some(0) || execution.stdout.trim()!="verified"{
                        return Err(format!("{src}: direct transfer failed. {}",execution.stderr))
                    }
                }
                Ok(paths.len())
            }.await;
            let _=tx.send(result);
        })));
        rx
    }
}
#[cfg(not(target_os = "android"))]

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
#[cfg(not(target_os = "android"))]

fn direct_command(ssh: &str, src: &str, dst: &str) -> Result<String, String> {
    if [src, dst].iter().any(|p| !p.starts_with('/') || p.chars().any(char::is_control)) {
        return Err("Use absolute paths without control characters.".into());
    }
    let receive = format!(
        r#"set -eu
umask 077
dst={}
if test -e "$dst" || test -L "$dst"; then echo 'Destination exists' >&2; exit 1; fi
tmp=$(mktemp -- "$dst.termian.XXXXXXXX")
trap 'rm -f -- "$tmp"' EXIT
IFS= read -r expected
cat > "$tmp"
actual=$(sha256sum < "$tmp")
test "$expected" = "$actual" || {{ echo 'SHA-256 mismatch' >&2; exit 1; }}
ln -T -- "$tmp" "$dst"
printf verified"#,
        quote(dst)
    );
    Ok(format!(
        r#"set -eu
src={}
test -f "$src" && test ! -L "$src" || exit 1
hash=$(sha256sum < "$src")
{{ printf '%s\n' "$hash"; cat -- "$src"; }} | {ssh} {}"#,
        quote(src),
        quote(&receive)
    ))
}

impl Channels {
    pub fn recovery_plan(
        &self,
        steps: Vec<crate::assistant::report::Recovery>,
    ) -> TaskResult<(Vec<bool>, Option<crate::assistant::report::Report>)> {
        use crate::assistant::report::{Report, COLLECT};
        let (tx, rx) = oneshot::channel();
        self.spawn(Box::new(move |handle, _| {
            Box::pin(async move {
                let result = async {
                    if steps.is_empty() || steps.len() > 6 || !steps.iter().all(|s| s.current() && s.selected) {
                        return Err("Select one to six current recovery actions.".into());
                    }
                    let mut outcomes = Vec::new();
                    for step in steps {
                        let report = super::exec(&handle, COLLECT).await.as_deref().and_then(Report::parse);
                        let ok = report.is_some_and(|r| r.recovery.iter().any(|s| s.command() == step.command()))
                            && step.current()
                            && !tx.is_canceled()
                            && super::exec(&handle, step.command()).await.is_some();
                        outcomes.push(ok);
                        if !ok {
                            break;
                        }
                    }
                    let after = super::exec(&handle, COLLECT).await.as_deref().and_then(Report::parse);
                    Ok((outcomes, after))
                }
                .await;
                let _ = tx.send(result);
            })
        }));
        rx
    }
}
