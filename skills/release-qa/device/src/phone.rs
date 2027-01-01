//! The connection to one iPhone, and what can be asked over it without touching the screen.

use std::{
    collections::HashMap,
    fmt::Debug,
    future::Future,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use idevice::{
    IdeviceService, ReadWrite, RemoteXpcClient, RsdService,
    core_device::AppServiceClient,
    core_device_proxy::CoreDeviceProxy,
    dvt::{message::AuxValue, remote_server::RemoteServerClient},
    heartbeat::HeartbeatClient,
    installation_proxy::InstallationProxyClient,
    provider::IdeviceProvider,
    rsd::RsdHandshake,
    tcp::handle::AdapterHandle,
    usbmuxd::{Connection, UsbmuxdAddr, UsbmuxdConnection},
    xpc::{Dictionary, XPCObject},
};
use plist::Value;
use tokio::{task::JoinHandle, time::timeout};

use crate::{display::Display, screen::Dump};

const ANSWER: Duration = Duration::from_secs(12);
const READER: &str = "com.apple.accessibility.axAuditDaemon.remoteAXService";

/// Runs one request with a time limit, and says which one failed.
pub async fn ask<T, E: Debug>(what: &str, request: impl Future<Output = Result<T, E>>) -> Result<T> {
    match timeout(ANSWER, request).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(anyhow!("{what} failed: {e:?}")),
        Err(_) => Err(anyhow!("{what}: no answer within {} s", ANSWER.as_secs())),
    }
}

/// A device the Mac's own device service knows, by cable or Wi-Fi.
#[derive(Debug, Clone)]
pub struct Found {
    pub udid: String,
    pub cable: bool,
}

pub async fn connected() -> Result<Vec<Found>> {
    let mut mux = UsbmuxdConnection::default().await.map_err(|e| anyhow!("the Mac's device service (usbmuxd): {e:?}"))?;
    let mut found: Vec<Found> = Vec::new();
    for d in ask("device list", mux.get_devices()).await? {
        let cable = d.connection_type == Connection::Usb;
        match found.iter_mut().find(|f| f.udid == d.udid) {
            Some(f) => f.cable |= cable,
            None => found.push(Found { udid: d.udid, cable }),
        }
    }
    Ok(found)
}

/// Talks to a CoreDevice service. Requests go one at a time.
pub struct Service(RemoteXpcClient<Box<dyn ReadWrite>>);

impl Service {
    pub async fn ask(&mut self, feature: &str, action: Option<&str>, input: Dictionary) -> Result<Value> {
        let id = || XPCObject::String(uuid::Uuid::new_v4().to_string());
        let text = |s: &str| XPCObject::String(s.to_string());
        let mut version = Dictionary::new();
        version.insert("components".into(), XPCObject::Array([629, 3].map(XPCObject::UInt64).to_vec()));
        version.insert("originalComponentsCount".into(), XPCObject::Int64(2));
        version.insert("stringValue".into(), text("629.3"));
        let mut request = Dictionary::new();
        let mut put = |k: &str, v: XPCObject| request.insert(format!("CoreDevice.{k}"), v);
        put("CoreDeviceDDIProtocolVersion", XPCObject::Int64(if action.is_some() { 2 } else { 0 }));
        put("action", XPCObject::Dictionary(Dictionary::new()));
        put("coreDeviceVersion", XPCObject::Dictionary(version));
        put("deviceIdentifier", id());
        put("featureIdentifier", text(feature));
        put("input", XPCObject::Dictionary(input));
        put("invocationIdentifier", id());
        if let Some(a) = action {
            put("actionIdentifier", text(a));
        }
        let name = feature.rsplit('.').next().unwrap_or(feature);
        let answer = ask(name, async {
            self.0.send_object(request, true).await?;
            self.0.recv().await
        })
        .await?;
        let d = answer.as_dictionary().ok_or_else(|| anyhow!("{name}: unreadable answer"))?;
        match (d.get("CoreDevice.output"), d.get("CoreDevice.error")) {
            (Some(out), _) => Ok(out.clone()),
            (None, Some(e)) => bail!("{name} was refused: {}", refusal(e)),
            _ => bail!("{name}: empty answer"),
        }
    }
}

/// The error's own words without the nested plumbing.
fn refusal(e: &Value) -> String {
    let d = e.as_dictionary();
    let code = d.and_then(|d| d.get("code")).and_then(Value::as_signed_integer);
    let domain = d.and_then(|d| d.get("domain")).and_then(Value::as_string);
    match (domain, code) {
        (Some(d), Some(c)) => format!("{d} {c}"),
        _ => format!("{e:?}").chars().take(300).collect(),
    }
}

pub struct Phone {
    pub udid: String,
    pub adapter: AdapterHandle,
    rsd: RsdHandshake,
    info: Option<Service>,
    /// The phone answers whether it is locked.
    tells_lock: bool,
    /// Installed apps by their folder on the phone: bundle id and the name people see.
    apps: HashMap<String, (String, String)>,
    beat: Option<JoinHandle<()>>,
}

impl Drop for Phone {
    fn drop(&mut self) {
        if let Some(b) = &self.beat {
            b.abort();
        }
    }
}

impl Phone {
    pub async fn open(udid: &str) -> Result<Self> {
        let mut mux = UsbmuxdConnection::default().await.map_err(|e| anyhow!("the Mac's device service (usbmuxd): {e:?}"))?;
        let devices = ask("device list", mux.get_devices()).await?;
        let device = devices
            .iter()
            .filter(|d| d.udid == udid)
            .max_by_key(|d| d.connection_type == Connection::Usb)
            .ok_or_else(|| anyhow!("{udid} is not connected: plug it in, unlock it, and tap Trust if it asks"))?;
        let provider = device.to_provider(UsbmuxdAddr::default(), "qaphone");
        // Over Wi-Fi the phone ends the connection unless its heartbeat is answered.
        let beat = match device.connection_type {
            Connection::Usb => None,
            _ => Some(heartbeat(&provider).await?),
        };
        let proxy = ask("connection to the phone (Developer Mode on?)", CoreDeviceProxy::connect(&provider)).await?;
        let port = proxy.tunnel_info().server_rsd_port;
        let mut adapter = proxy.create_software_tunnel().map_err(|e| anyhow!("tunnel: {e:?}"))?.to_async_handle();
        let stream = ask("tunnel", adapter.connect(port)).await?;
        let rsd = ask("service list", RsdHandshake::new(stream)).await?;
        let phone = Self { udid: udid.into(), adapter, rsd, info: None, tells_lock: true, apps: HashMap::new(), beat };
        let version = phone.version();
        if version.split('.').next().and_then(|v| v.parse::<u32>().ok()).is_some_and(|v| v < 27) {
            bail!("this iPhone runs iOS {version}; reading and touching the screen needs iOS 27 or later");
        }
        if !phone.rsd.services.contains_key(READER) {
            bail!(
                "the phone doesn't offer its developer services yet. Run \
                 `xcrun devicectl device info ddiServices --device {udid}` once with the phone unlocked, then retry"
            );
        }
        Ok(phone)
    }

    pub fn version(&self) -> String {
        let p = &self.rsd.properties;
        let v = p.get("ProductVersion").or_else(|| p.get("OSVersion"));
        v.and_then(Value::as_string).unwrap_or("?").to_string()
    }

    async fn stream(&mut self, name: &str) -> Result<Box<dyn ReadWrite>> {
        let port = self.rsd.services.get(name).ok_or_else(|| anyhow!("the phone doesn't offer {name}"))?.port;
        Ok(Box::new(ask(name, self.adapter.connect(port)).await?))
    }

    pub async fn service(&mut self, name: &str) -> Result<Service> {
        let stream = self.stream(name).await?;
        let client = ask(name, async {
            let mut c = RemoteXpcClient::new(stream).await?;
            c.do_handshake().await?;
            Ok::<_, idevice::IdeviceError>(c)
        })
        .await?;
        Ok(Service(client))
    }

    pub async fn client<T: RsdService>(&mut self) -> Result<T> {
        let name = T::rsd_service_name();
        ask(&name, T::connect_rsd(&mut self.adapter, &mut self.rsd)).await
    }

    pub async fn display(&mut self) -> Result<Display> {
        // Now and then the phone leaves this one unanswered; a new connection helps.
        for last in [false, false, true] {
            let mut s = match self.info.take() {
                Some(s) => s,
                None => self.service("com.apple.coredevice.deviceinfo").await?,
            };
            let asked = s.ask("com.apple.coredevice.feature.getdisplayinfo", None, Dictionary::new());
            match timeout(Duration::from_millis(1500), asked).await {
                Ok(answer) => {
                    let display = Display::parse(&answer?);
                    self.info = Some(s);
                    return display;
                }
                Err(_) if last => break,
                Err(_) => {}
            }
        }
        bail!("the phone didn't say what its screen looks like; retry")
    }

    /// Whether the phone is locked. `false` also when it doesn't say, as some versions don't.
    pub async fn locked(&mut self) -> bool {
        if !self.tells_lock {
            return false;
        }
        let asked = async {
            let mut s = self.service("com.apple.coredevice.deviceinfo").await?;
            s.ask("com.apple.coredevice.feature.getlockstate", None, Dictionary::new()).await
        };
        let answer = timeout(Duration::from_secs(2), asked).await;
        let locked = answer.ok().and_then(Result::ok).and_then(|a| {
            let d = a.as_dictionary()?;
            d.get("passcodeLocked").or_else(|| d.get("locked"))?.as_boolean()
        });
        self.tells_lock = locked.is_some();
        locked == Some(true)
    }

    pub async fn launch(&mut self, bundle: &str, fresh: bool) -> Result<i64> {
        let mut c: AppServiceClient<_> = self.client().await?;
        let launched = ask(&format!("launch of {bundle}"), c.launch_application(bundle, &[], fresh, false, None, None, None))
            .await
            .context("is the app installed, and is the phone unlocked?")?;
        Ok(i64::from(launched.pid))
    }

    async fn processes(&mut self) -> Result<Vec<(i64, String)>> {
        let mut c: AppServiceClient<_> = self.client().await?;
        let list = ask("process list", c.list_processes()).await?;
        Ok(list.into_iter().filter_map(|p| Some((i64::from(p.pid), p.executable_url?.relative))).collect())
    }

    /// Bundle ids of `pids`; the process's name for one that is no installed app.
    pub async fn owners(&mut self, pids: &[i64]) -> Result<HashMap<i64, String>> {
        let running = self.processes().await?;
        let mut owners = HashMap::new();
        for (pid, path) in running.into_iter().filter(|(p, _)| pids.contains(p)) {
            let path = decoded(path.trim_start_matches("file://"));
            let name = path.rsplit('/').next().unwrap_or("?").to_string();
            // An app's own process only, not an extension inside its folder.
            let folder = path.rsplit_once('/').map(|(f, _)| f).filter(|f| f.ends_with(".app"));
            let owner = match folder {
                Some(f) => self.bundle(f).await?.unwrap_or(name),
                None => name,
            };
            owners.insert(pid, owner);
        }
        Ok(owners)
    }

    async fn bundle(&mut self, folder: &str) -> Result<Option<String>> {
        let folder = plain(folder);
        if !self.apps.contains_key(&folder) {
            self.list_apps().await?;
        }
        Ok(self.apps.get(&folder).map(|(id, _)| id.clone()))
    }

    async fn list_apps(&mut self) -> Result<()> {
        let mut c: InstallationProxyClient = self.client().await?;
        let wanted = ["CFBundleIdentifier", "Path", "CFBundleDisplayName", "CFBundleName"];
        let mut options = plist::Dictionary::new();
        options.insert("ApplicationType".into(), "Any".into());
        options.insert("ReturnAttributes".into(), Value::Array(wanted.map(Value::from).to_vec()));
        for app in ask("app list", c.browse(Some(options.into()))).await? {
            let get = |k: &str| app.as_dictionary().and_then(|d| d.get(k)).and_then(Value::as_string);
            if let (Some(id), Some(path)) = (get("CFBundleIdentifier"), get("Path")) {
                let name = get("CFBundleDisplayName").or_else(|| get("CFBundleName")).unwrap_or_default();
                self.apps.insert(plain(path), (id.to_string(), name.to_string()));
            }
        }
        Ok(())
    }

    /// The names of `bundles` as the phone shows them. Fails for an app that isn't installed.
    pub async fn names(&mut self, bundles: &[String]) -> Result<Vec<String>> {
        self.list_apps().await?;
        let name = |b: &String| {
            let app = self.apps.values().find(|(id, _)| id == b);
            app.map(|(_, n)| n.clone()).ok_or_else(|| anyhow!("{b} is not installed on this phone"))
        };
        bundles.iter().map(name).collect()
    }

    /// Ends the phone's screen-reading service, which starts again on the next reading. For when
    /// it stopped answering altogether.
    pub async fn restart_reader(&mut self) -> Result<()> {
        let running = self.processes().await?;
        let Some((pid, _)) = running.iter().find(|(_, p)| p.ends_with("/axauditd")) else {
            bail!("the screen-reading service is not running");
        };
        let mut c: AppServiceClient<_> = self.client().await?;
        ask("restart of the screen-reading service", c.send_signal(*pid as u32, 9)).await?;
        Ok(())
    }

    /// What is on screen now. Every reading has its own connection, so an answer can only belong
    /// to this one. `touched`: the screen probably changed since the last reading.
    pub async fn read(&mut self, limit: Duration, touched: bool, identifiers: bool) -> Result<Dump> {
        let until = Instant::now() + limit;
        // Each request makes the phone start over, so be more patient every time.
        let mut patience = Duration::from_secs(4);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!(
                    "the screen could not be read within {} s: it may be locked, still moving, or playing. \
                     Look at a screenshot and retry; if it keeps failing, run `qaphone fix-reader`",
                    limit.as_secs()
                );
            }
            if let Some(d) = self.read_once(patience.min(left), touched, identifiers).await? {
                return Ok(d);
            }
            patience *= 2;
        }
    }

    async fn read_once(&mut self, patience: Duration, touched: bool, identifiers: bool) -> Result<Option<Dump>> {
        let stream = self.stream(READER).await?;
        let mut link = RemoteServerClient::new(stream);
        subscribe(&mut link).await?;
        let began = Instant::now();
        let mut again = touched.then(|| began + Duration::from_millis(800));
        let mut first: Option<(Dump, Instant)> = None;
        loop {
            // Identifiers come in a second answer, usually half a second after the first.
            let end = match &first {
                Some((_, at)) => *at + Duration::from_millis(if identifiers { 1800 } else { 0 }),
                None => began + patience,
            };
            let now = Instant::now();
            if now >= end {
                return Ok(first.map(|(d, _)| d));
            }
            if first.is_none() && again.is_some_and(|a| now >= a) {
                // Right after a change the phone tends to leave the first request unanswered.
                again = None;
                subscribe(&mut link).await?;
            }
            let wait = if first.is_none() { again.map_or(end, |a| a.min(end)) } else { end };
            let message = match timeout(wait - now, link.read_message(0)).await {
                Ok(Ok(m)) => m,
                Ok(Err(e)) if first.is_none() => bail!("screen reading broke off: {e:?}"),
                Ok(Err(_)) => return Ok(first.map(|(d, _)| d)),
                Err(_) => continue,
            };
            if message.data.as_ref().and_then(Value::as_string) != Some("processDataFromRemoteDevice:") {
                continue;
            }
            let Some(AuxValue::Array(bytes)) = message.aux.and_then(|a| a.values.into_iter().next()) else { continue };
            let Ok(Some(dump)) = Dump::parse(&bytes) else { continue };
            match &mut first {
                None if !dump.additional && !dump.is_empty() => first = Some((dump, Instant::now())),
                Some((d, _)) if dump.additional && d.describes_same(&dump) => {
                    d.add(&dump);
                    return Ok(first.map(|(d, _)| d));
                }
                // The screen changed while waiting: the newer one counts.
                Some(_) if !dump.additional && !dump.is_empty() => first = Some((dump, Instant::now())),
                _ => {}
            }
        }
    }
}

/// /private/var and /var are the same place.
fn plain(path: &str) -> String {
    path.trim_start_matches("/private").trim_end_matches('/').to_string()
}

/// Undoes a file address's %-escapes.
fn decoded(path: &str) -> String {
    let b = path.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| path.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn subscribe(link: &mut RemoteServerClient<Box<dyn ReadWrite>>) -> Result<()> {
    let yes = vec![AuxValue::archived_value(true)];
    ask("screen reading", link.call_method(0, Some("clientNeedsAccessibility:"), Some(yes), false)).await
}

async fn heartbeat(provider: &impl IdeviceProvider) -> Result<JoinHandle<()>> {
    let mut client = ask("heartbeat", HeartbeatClient::connect(provider)).await?;
    let mut wait = ask("heartbeat", client.get_marco(10)).await?;
    ask("heartbeat", client.send_polo()).await?;
    Ok(tokio::task::spawn_local(async move {
        while let Ok(next) = client.get_marco(wait + 5).await {
            wait = next;
            if client.send_polo().await.is_err() {
                break;
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_folders_with_spaces_and_hangul() {
        assert_eq!(super::decoded("/a/My%20App.app/%EA%B8%80"), "/a/My App.app/글");
        assert_eq!(super::decoded("/a/100%"), "/a/100%");
    }
}
