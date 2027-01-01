//! `qaphone`: lets a QA agent read and operate a real iPhone.

mod archive;
mod args;
mod display;
mod hands;
mod keyboard;
mod phone;
mod screen;
mod session;

use std::{
    io::{BufRead, BufReader, Read, Write},
    os::{fd::AsRawFd, unix::{fs::PermissionsExt, net::UnixStream, process::CommandExt}},
    path::PathBuf,
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use crate::{args::Args, session::{Session, Setup}};

const HELP: &str = "\
qaphone - read and operate a real iPhone (iOS 27 or later) for QA

  qaphone devices                         phones the Mac can reach
  qaphone start --device UDID --app BUNDLE_ID [--also BUNDLE_ID]... [--evidence FOLDER]
  qaphone stop                            lift everything and end the session
  qaphone status

Reading. Elements are numbered e1, e2, ...; numbers count until the next reading.
  qaphone screen                          what is on screen, once it holds still
  qaphone wait --text T | --gone T [--within SECONDS]
  qaphone shot NAME                       screenshot into the evidence folder

Doing. Every one of these prints the new screen.
  qaphone launch [--fresh]                open the app; --fresh ends it first
  qaphone tap TARGET [--hold MS] [--twice]    TARGET: e3, an exact label or identifier, or x,y
  qaphone swipe X,Y X,Y [--ms MS]         from x=1 to go back, as with a finger
  qaphone scroll down|up|left|right [--until TEXT] [--in TARGET]
  qaphone type 'TEXT'                     into the field being edited: Korean, Latin, digits, signs
  qaphone key return|delete|select-all|escape|tab|undo|...
  qaphone press home|lock|volume-up|volume-down
  --system                                allows a touch on a system alert, or on a sheet that another
                                          process shows in the app (sharing, photo picker)

  qaphone scenario ID                     the following steps are recorded for this scenario
  qaphone fix-reader                      when the screen can't be read at all any more
";

/// Ends a session nobody uses, so the phone isn't left sharing its screen.
const IDLE: Duration = Duration::from_secs(30 * 60);
/// Lets go of the phone's screen when nothing was asked for this long.
const REST: Duration = Duration::from_secs(30);

pub fn home() -> PathBuf {
    let base = std::env::var_os("RELEASE_QA_HOME").map(PathBuf::from);
    base.unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".release-qa"))
}

fn socket() -> PathBuf {
    home().join("qaphone.sock")
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        None | Some("help" | "--help" | "-h") => Ok(HELP.to_string()),
        Some("version") => Ok(concat!(env!("CARGO_PKG_VERSION"), "\n").to_string()),
        Some("devices") => devices(),
        Some("start") => start(&args[1..]),
        Some("serve") => serve(args[1..].to_vec()).map(|()| String::new()),
        _ => send(&args),
    };
    match result {
        Ok(text) => {
            let _ = std::io::stdout().write_all(text.as_bytes());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn runtime<T>(work: impl Future<Output = T>) -> Result<T> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    Ok(tokio::task::LocalSet::new().block_on(&rt, work))
}

fn devices() -> Result<String> {
    let found = runtime(phone::connected())??;
    if found.is_empty() {
        return Ok("no iPhone is connected: plug one in, unlock it, and tap Trust if it asks\n".into());
    }
    Ok(found.iter().map(|d| format!("{} {}\n", d.udid, if d.cable { "cable" } else { "Wi-Fi" })).collect())
}

/// Starts the session in the background and waits until it is ready.
fn start(args: &[String]) -> Result<String> {
    setup(args.to_vec())?;
    std::fs::create_dir_all(home())?;
    if UnixStream::connect(socket()).is_ok() {
        bail!("a session is already open: use it, or end it with `qaphone stop` if it is yours");
    }
    let log = std::fs::File::create(home().join("qaphone.log"))?;
    let mut child = Command::new(std::env::current_exe()?)
        .arg("serve")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(log)
        .process_group(0)
        .spawn()?;
    let mut first = String::new();
    BufReader::new(child.stdout.take().expect("piped")).read_line(&mut first)?;
    match first.trim().strip_prefix("ready ") {
        Some(about) => Ok(format!("{about}\n")),
        None => {
            child.wait()?;
            let why = std::fs::read_to_string(home().join("qaphone.log")).unwrap_or_default();
            bail!("{}", why.trim().trim_start_matches("error: "))
        }
    }
}

fn setup(args: Vec<String>) -> Result<Setup> {
    let mut args = Args::new(args);
    let udid = args.value("--device")?.context("--device UDID is missing; `qaphone devices` lists them")?;
    let mut apps = vec![args.value("--app")?.context("--app BUNDLE_ID is missing")?];
    while let Some(a) = args.value("--also")? {
        apps.push(a);
    }
    let evidence = args.value("--evidence")?.map(std::path::absolute).transpose()?;
    args.end()?;
    Ok(Setup { udid, apps, evidence })
}

type Client = tokio::io::BufReader<tokio::net::UnixStream>;

/// What a client asks. One that says nothing must not hold up the session.
async fn request(stream: tokio::net::UnixStream, patience: Duration) -> Option<(Client, Vec<String>)> {
    let mut client = tokio::io::BufReader::new(stream);
    let mut line = String::new();
    tokio::time::timeout(patience, client.read_line(&mut line)).await.ok()?.ok()?;
    Some((client, serde_json::from_str(&line).ok()?))
}

async fn answer(mut client: Client, result: Result<String>) {
    let text = match result {
        Ok(t) => format!("+{t}"),
        Err(e) => format!("-{e:#}"),
    };
    let sent = async {
        client.write_all(text.as_bytes()).await?;
        client.shutdown().await
    };
    let _ = tokio::time::timeout(Duration::from_secs(3), sent).await;
}

fn serve(args: Vec<String>) -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let setup = setup(args)?;
    let lock = std::fs::File::create(home().join("qaphone.lock"))?;
    // SAFETY: a plain call on an open file.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        bail!("a session is already open: use it, or end it with `qaphone stop` if it is yours");
    }
    runtime(async move {
        let mut session = Session::open(setup).await?;
        let about = session.run(vec!["status".into()]).await?;
        let path = socket();
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        print!("ready {about}");
        std::io::stdout().flush()?;
        let (mut end, mut hangup) = (signal(SignalKind::terminate())?, signal(SignalKind::hangup())?);
        let mut idle = Duration::ZERO;
        // Who asked for the end, if someone did.
        let mut ended_by: Option<Client> = None;
        loop {
            let stream = tokio::select! {
                s = listener.accept() => s,
                _ = end.recv() => break,
                _ = hangup.recv() => break,
                _ = tokio::time::sleep(REST) => {
                    let _ = session.rest().await;
                    idle += REST;
                    if idle >= IDLE { break } else { continue }
                }
            };
            let Ok((stream, _)) = stream else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let Some((mut client, command)) = request(stream, Duration::from_secs(3)).await else { continue };
            idle = Duration::ZERO;
            if command.first().is_some_and(|c| c == "stop") {
                ended_by = Some(client);
                break;
            }
            let stop = session.stopper();
            stop.set(false);
            let mut quit = false;
            let result = {
                let work = session.run(command);
                tokio::pin!(work);
                let mut nothing = [0u8; 1];
                loop {
                    tokio::select! {
                        r = &mut work => break r,
                        // The one who asked is gone: nothing more may happen on the phone.
                        _ = tokio::io::AsyncReadExt::read(&mut client, &mut nothing), if !stop.get() => stop.set(true),
                        Ok((other, _)) = listener.accept(), if ended_by.is_none() => {
                            match request(other, Duration::from_millis(200)).await {
                                Some((c, asked)) if asked.first().is_some_and(|a| a == "stop") => {
                                    stop.set(true);
                                    ended_by = Some(c);
                                }
                                Some((c, _)) => answer(c, Err(anyhow!("another command is still running"))).await,
                                None => {}
                            }
                        }
                        _ = end.recv() => { stop.set(true); quit = true }
                        _ = hangup.recv() => { stop.set(true); quit = true }
                    }
                }
            };
            answer(client, result).await;
            if quit || ended_by.is_some() {
                break;
            }
        }
        let closed = session.close().await;
        let _ = std::fs::remove_file(&path);
        if let Some(client) = ended_by {
            let told = closed.map(|()| "session ended\n".to_string()).map_err(|e| {
                e.context("the session ended, but the phone may still be sharing its screen with this Mac, which blocks its camera. Start and stop a session once more, or restart the phone")
            });
            answer(client, told).await;
        }
        Ok(())
    })?
}

fn send(args: &[String]) -> Result<String> {
    let mut stream = UnixStream::connect(socket()).map_err(|_| anyhow!("no session is open: `qaphone start` opens one"))?;
    stream.write_all(format!("{}\n", serde_json::to_string(args)?).as_bytes())?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    match answer.split_at_checked(1) {
        Some(("+", text)) => Ok(text.to_string()),
        Some(("-", why)) => bail!("{}", why.trim_end()),
        _ => bail!("the session ended without an answer; see {}", home().join("qaphone.log").display()),
    }
}
