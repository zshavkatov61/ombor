//! Обновление кассы на GPUI без установщика (часть 3). Касса — один переносной exe, поэтому новая
//! версия ставится на его место:
//!
//! 1. check: тот же адрес, что у окна на Tauri (update::endpoint в core), с `&app=gpui`: сервер
//!    отдаёт свой выпуск GPUI в формате updater-а Tauri ({version, notes, pub_date, url,
//!    signature}) или 204.
//! 2. install: файл скачивается целиком в память, подпись minisign проверяется тем же ключом, что у
//!    окна на Tauri (pubkey в src-tauri/tauri.conf.json); не сошлась — ничего не ставится.
//! 3. Работающий exe переименовывается в `<имя>.old` (Windows это разрешает), новый ложится на его
//!    место и запускается с KASSA_UPDATE_SIGNAL. Новый первым делом пишет этот файл; дождались —
//!    прежняя версия закрывается (окно освобождает замок папки данных, новая его ждёт). Не
//!    запустился, упал раньше или молчит — новый убирается, прежний возвращается на место.
//! 4. Новая версия, запущенная обновлением, до первого кадра держит рядом `<имя>.pending`. Первый
//!    кадр нарисован — `.old` и `.pending` удаляются. Если новая упала, не дойдя до кадра,
//!    следующий запуск видит `.pending` и возвращает прежнюю версию (roll_back).
//!
//! На macOS и Linux (разработка) обновление не ставится: «обновление поддерживается только на
//! Windows». Для проверок в debug-сборке: KASSA_UPDATE_SERVER (другой сервер обновлений),
//! KASSA_UPDATE_PUBKEY (другой ключ) и KASSA_UPDATE_ANY_OS=1 (ставить и не на Windows).

use base64::Engine as _;
use kassa::app::{Update, Updater};
use kassa::t;
use serde::Deserialize;
use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Версия этой программы: её сервер сравнивает со своим выпуском GPUI.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Новая версия, запущенная обновлением, пишет сюда, что она работает.
pub const SIGNAL: &str = "KASSA_UPDATE_SIGNAL";

/// Отклик прежней версии, возвращённой roll_back (его никто не ждёт, файл убирается при запуске).
pub const ROLLBACK_SIGNAL: &str = "rollback.started";

/// Сколько прежняя версия ждёт отклика новой.
pub const START_WAIT: Duration = Duration::from_secs(20);

/// Больше программа кассы не бывает: защита от бесконечного ответа сервера.
const MAX_SIZE: u64 = 300 * 1024 * 1024;

/// Настройки окна на Tauri: оттуда ключ, которому верят обе программы.
const TAURI_CONF: &str = include_str!("../../src-tauri/tauri.conf.json");

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Переменная окружения, которую слушает только debug-сборка (проверки).
fn debug_var(name: &str) -> Option<String> {
    if cfg!(debug_assertions) { std::env::var(name).ok().filter(|v| !v.is_empty()) } else { None }
}

/// Открытый ключ обновлений (base64 текста ключа minisign), как pubkey в tauri.conf.json.
pub fn trusted_key() -> Result<String, String> {
    if let Some(key) = debug_var("KASSA_UPDATE_PUBKEY") {
        return Ok(key);
    }
    let conf: serde_json::Value = serde_json::from_str(TAURI_CONF).map_err(|e| format!("tauri.conf.json: {e}"))?;
    conf["plugins"]["updater"]["pubkey"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "в tauri.conf.json нет ключа обновлений".into())
}

/// Ответ сервера о новой версии (формат updater-а Tauri).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Release {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    pub url: String,
    pub signature: String,
}

/// Названия ОС и процессора, как их подставляет updater Tauri.
fn target() -> (&'static str, &'static str) {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let arch = match std::env::consts::ARCH {
        "x86" => "i686",
        "arm" => "armv7",
        arch => arch,
    };
    (os, arch)
}

/// Адрес проверки: переменные updater-а Tauri подставлены, касса на GPUI просит свой выпуск.
pub fn address(endpoint: &str) -> String {
    let (os, arch) = target();
    let mut url = endpoint.replace("{{current_version}}", VERSION).replace("{{target}}", os).replace("{{arch}}", arch);
    if let Some(server) = debug_var("KASSA_UPDATE_SERVER")
        && let Some(at) = url.find("/api/v1/kassa/update")
    {
        url = format!("{}{}", server.trim_end_matches('/'), &url[at..]);
    }
    url.push(if url.contains('?') { '&' } else { '?' });
    url.push_str("app=gpui");
    url
}

/// «1.10.0» новее «1.9.3». Нечисловые части считаются нулём, лишнее после «-» и «+» не важно.
pub fn newer(remote: &str, current: &str) -> bool {
    let key = |version: &str| -> Vec<u64> {
        let core = version.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or_default();
        let mut parts: Vec<u64> = core.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        while parts.last() == Some(&0) {
            parts.pop();
        }
        parts
    };
    key(remote) > key(current)
}

fn agent(global: Duration) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(7)))
        .timeout_global(Some(global))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

/// Спрашивает сервер. Ok(None): обновлять нечего (204 или версия не новее этой).
pub fn ask(endpoint: &str) -> Result<Option<Release>, String> {
    let mut answer = agent(Duration::from_secs(30))
        .get(&address(endpoint))
        .call()
        .map_err(|e| format!("нет связи с сервером обновлений: {e}"))?;
    match answer.status().as_u16() {
        204 => Ok(None),
        200 => {
            let release: Release =
                answer.body_mut().read_json().map_err(|e| format!("сервер обновлений ответил непонятно: {e}"))?;
            if release.url.trim().is_empty() || release.signature.trim().is_empty() {
                return Err("сервер обновлений не прислал файл или подпись".into());
            }
            Ok(newer(&release.version, VERSION).then_some(release))
        }
        code => Err(format!("сервер обновлений ответил {code}")),
    }
}

/// Скачивает файл целиком. progress: сколько байт пришло этой частью и сколько всего.
pub fn download(url: &str, progress: &mut dyn FnMut(usize, Option<u64>)) -> Result<Vec<u8>, String> {
    let mut answer = agent(Duration::from_secs(30 * 60))
        .get(url)
        .call()
        .map_err(|e| t!("не удалось скачать обновление: {error}", error = e))?;
    let code = answer.status().as_u16();
    if code != 200 {
        return Err(t!("сервер не отдал файл обновления (ответ {status})", status = code));
    }
    let total = answer.body().content_length();
    if total.is_some_and(|t| t > MAX_SIZE) {
        return Err(t!("файл обновления слишком большой"));
    }
    let mut reader = answer.body_mut().with_config().limit(MAX_SIZE).reader();
    let mut bytes = Vec::with_capacity(total.unwrap_or(0) as usize);
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk).map_err(|e| t!("скачивание прервалось: {error}", error = e))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        progress(n, total);
    }
    if total.is_some_and(|t| t != bytes.len() as u64) {
        return Err(t!("файл обновления пришёл не целиком"));
    }
    Ok(bytes)
}

/// Подпись minisign, как её проверяет updater Tauri: и ключ, и подпись — base64 своего текста.
pub fn verify(data: &[u8], signature: &str, key: &str) -> Result<(), String> {
    let text = |b64: &str| {
        base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok().and_then(|bytes| String::from_utf8(bytes).ok())
    };
    let key = text(key)
        .and_then(|text| minisign_verify::PublicKey::decode(&text).ok())
        .ok_or_else(|| t!("ключ обновлений в программе повреждён"))?;
    let signature = text(signature)
        .and_then(|text| minisign_verify::Signature::decode(&text).ok())
        .ok_or_else(|| t!("подпись обновления повреждена, обновление не поставлено"))?;
    key.verify(data, &signature, true)
        .map_err(|_| t!("подпись обновления не сошлась: файл не от Ombor или повреждён, обновление не поставлено"))
}

// ------------------------------------------------------------------ замена exe

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.file_name().map(OsString::from).unwrap_or_default();
    name.push(".");
    name.push(suffix);
    exe.with_file_name(name)
}

/// Антивирус может держать только что записанный файл: несколько попыток.
fn retry<T>(mut action: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut tries = 0;
    loop {
        match action() {
            Ok(value) => return Ok(value),
            Err(e) if tries < 10 && e.kind() != std::io::ErrorKind::NotFound => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => return Err(e),
        }
    }
}

fn remove(path: &Path) -> std::io::Result<()> {
    match retry(|| std::fs::remove_file(path)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Прежняя версия снова на месте exe (новая убрана).
fn put_back(exe: &Path) -> std::io::Result<()> {
    let old = sibling(exe, "old");
    if !old.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "нет прежней версии"));
    }
    remove(exe)?;
    retry(|| std::fs::rename(&old, exe))
}

/// Кладёт новую версию на место exe и запускает её с теми же аргументами. Ok — новая откликнулась
/// (записала signal), прежней пора закрыться. Ошибка — на месте снова прежняя версия.
pub fn replace_and_start(exe: &Path, bytes: &[u8], args: &[OsString], signal: &Path, wait: Duration) -> Result<(), String> {
    let (new, old) = (sibling(exe, "new"), sibling(exe, "old"));
    let folder = |e: std::io::Error| {
        t!("не удалось записать в папку программы {folder}: {error}", folder = exe.parent().unwrap_or(exe).display(), error = e)
    };
    std::fs::write(&new, bytes).map_err(folder)?;
    let permissions = std::fs::metadata(exe).map_err(folder)?.permissions();
    std::fs::set_permissions(&new, permissions).map_err(folder)?;
    let placed = remove(&old).and_then(|()| retry(|| std::fs::rename(exe, &old)));
    if let Err(e) = placed {
        let _ = remove(&new);
        return Err(folder(e));
    }
    if let Err(e) = retry(|| std::fs::rename(&new, exe)) {
        let _ = retry(|| std::fs::rename(&old, exe));
        let _ = remove(&new);
        return Err(folder(e));
    }
    let _ = remove(signal);
    let failed = |problem: String| {
        let restored = put_back(exe);
        let _ = remove(signal);
        match restored {
            Ok(()) => problem,
            Err(e) => t!(
                "{problem}; прежнюю версию вернуть не удалось ({error}), она лежит рядом: {path}",
                problem = problem,
                error = e,
                path = old.display()
            ),
        }
    };
    let mut child = match Command::new(exe).args(args).env(SIGNAL, signal).stdin(Stdio::null()).spawn() {
        Ok(child) => child,
        Err(e) => return Err(failed(t!("новая версия не запускается: {error}", error = e))),
    };
    let started = Instant::now();
    loop {
        if signal.exists() {
            let _ = remove(signal);
            return Ok(());
        }
        match child.try_wait() {
            Ok(Some(status)) => return Err(failed(t!("новая версия закрылась сразу после запуска ({status})", status = status))),
            Ok(None) if started.elapsed() > wait => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(t!("новая версия не ответила")));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(failed(t!("новая версия не отвечает: {error}", error = e))),
        }
    }
}

/// Самое начало main: если программу запустило обновление, сообщить прежней версии, что новая
/// работает. true — запущена обновлением (замок папки данных стоит подождать: прежняя закрывается).
pub fn signal_parent() -> bool {
    let Some(signal) = std::env::var_os(SIGNAL).filter(|s| !s.is_empty()) else { return false };
    let _ = std::fs::write(&signal, std::process::id().to_string());
    true
}

/// Новая версия, запущенная обновлением, ещё не нарисовала первый кадр.
pub fn mark_pending(exe: &Path) {
    if sibling(exe, "old").exists() {
        let _ = std::fs::write(sibling(exe, "pending"), VERSION);
    }
}

/// Первый кадр нарисован: новая версия работает, прежняя больше не нужна. Прежний процесс мог ещё
/// не закрыться до конца (файл занят), поэтому попытки идут несколько секунд.
pub fn confirm(exe: &Path) -> std::io::Result<()> {
    remove(&sibling(exe, "pending"))?;
    let _ = remove(&sibling(exe, "new"));
    let _ = remove(&sibling(exe, "bad"));
    let old = sibling(exe, "old");
    let started = Instant::now();
    loop {
        match remove(&old) {
            Err(_) if started.elapsed() < Duration::from_secs(15) => std::thread::sleep(Duration::from_millis(500)),
            other => return other,
        }
    }
}

/// Прошлый запуск после обновления не дошёл до первого кадра (`.pending` и `.old` на месте): эта
/// версия не работает, возвращается прежняя и запускается вместо неё. Звать, держа замок папки
/// данных (никакая другая копия не работает). true — запущена прежняя, этой надо выйти.
pub fn roll_back(exe: &Path, args: &[OsString], signal: &Path) -> Result<bool, String> {
    let (pending, old) = (sibling(exe, "pending"), sibling(exe, "old"));
    if !pending.exists() {
        return Ok(false);
    }
    if !old.exists() {
        let _ = remove(&pending);
        return Ok(false);
    }
    let bad = sibling(exe, "bad");
    let _ = remove(&bad);
    retry(|| std::fs::rename(exe, &bad)).map_err(|e| format!("не удалось убрать неработающую версию: {e}"))?;
    if let Err(e) = retry(|| std::fs::rename(&old, exe)) {
        let _ = retry(|| std::fs::rename(&bad, exe));
        return Err(format!("не удалось вернуть прежнюю версию: {e}"));
    }
    let _ = remove(&pending);
    Command::new(exe)
        .args(args)
        .env(SIGNAL, signal)
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("прежняя версия возвращена, но не запускается: {e}"))?;
    Ok(true)
}

// ------------------------------------------------------------------ Updater для core

/// Обновления для kassa::app::Kassa. restart: новая версия запущена, окну пора закрыться.
pub struct SelfUpdate {
    found: Mutex<Option<Release>>,
    key: String,
    /// Папка данных: в ней файл отклика новой версии.
    dir: PathBuf,
    restart: Box<dyn Fn() + Send + Sync>,
}

impl SelfUpdate {
    pub fn new(dir: PathBuf, restart: impl Fn() + Send + Sync + 'static) -> Result<SelfUpdate, String> {
        Ok(SelfUpdate { found: Mutex::new(None), key: trusted_key()?, dir, restart: Box::new(restart) })
    }
}

/// Ставить ли обновление на этой ОС.
fn supported() -> bool {
    cfg!(windows) || debug_var("KASSA_UPDATE_ANY_OS").is_some_and(|v| v != "0")
}

impl Updater for SelfUpdate {
    fn check(&self, endpoint: &str) -> Result<Option<Update>, String> {
        let release = ask(endpoint)?;
        let update = release.as_ref().map(|r| Update { version: r.version.clone(), notes: r.notes.clone().unwrap_or_default() });
        *held(&self.found) = release;
        Ok(update)
    }

    fn install(&self, update: &Update, progress: &mut dyn FnMut(usize, Option<u64>)) -> Result<(), String> {
        let release = held(&self.found).clone().filter(|r| r.version == update.version).ok_or_else(|| t!("Обновлений нет"))?;
        let bytes = download(&release.url, progress)?;
        verify(&bytes, &release.signature, &self.key)?;
        if !supported() {
            return Err(t!("обновление поддерживается только на Windows"));
        }
        let exe = std::env::current_exe().map_err(|e| t!("не найден файл программы: {error}", error = e))?;
        let signal = self.dir.join(format!("update-{}.started", std::process::id()));
        let args: Vec<OsString> = std::env::args_os().skip(1).collect();
        replace_and_start(&exe, &bytes, &args, &signal, START_WAIT)?;
        (self.restart)();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;

    /// Одноразовый ключ (не ключ выпусков): подпись в формате tauri signer, base64 текста.
    fn throwaway() -> minisign::KeyPair {
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap()
    }

    fn b64(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    fn sign(pair: &minisign::KeyPair, data: &[u8]) -> String {
        b64(&minisign::sign(Some(&pair.pk), &pair.sk, std::io::Cursor::new(data), Some("file:kassa.exe"), None)
            .unwrap()
            .to_string())
    }

    fn public(pair: &minisign::KeyPair) -> String {
        b64(&pair.pk.to_box().unwrap().to_string())
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kassa-gpui-update-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Заглушка сервера: на каждый запрос (по очереди) отдаёт следующий ответ и запоминает путь.
    fn stub(answers: impl FnOnce(&str) -> Vec<(u16, &'static str, Vec<u8>)>) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let answers = answers(&address);
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for (code, kind, body) in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                request.read_line(&mut line).unwrap();
                let _ = tell.send(line.split_whitespace().nth(1).unwrap_or_default().to_string());
                loop {
                    let mut header = String::new();
                    if request.read_line(&mut header).unwrap() <= 2 {
                        break;
                    }
                }
                let reason = if code == 200 { "OK" } else { "Other" };
                write!(
                    stream,
                    "HTTP/1.1 {code} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        (address, told)
    }

    /// Для проверки на живом окне: `KASSA_SIGN_FILE=путь cargo test sign_a_file -- --ignored`
    /// подписывает файл одноразовым ключом и кладёт рядом `<файл>.sig.b64` (поле signature для
    /// заглушки сервера) и `<файл>.key.b64` (для KASSA_UPDATE_PUBKEY в debug-сборке).
    #[test]
    #[ignore]
    fn sign_a_file() {
        let path = PathBuf::from(std::env::var("KASSA_SIGN_FILE").expect("KASSA_SIGN_FILE"));
        let pair = throwaway();
        let data = std::fs::read(&path).unwrap();
        std::fs::write(sibling(&path, "sig.b64"), sign(&pair, &data)).unwrap();
        std::fs::write(sibling(&path, "key.b64"), public(&pair)).unwrap();
    }

    #[test]
    fn the_tauri_key_is_trusted_and_parses() {
        let key = trusted_key().unwrap();
        let text = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(&key).unwrap()).unwrap();
        assert!(text.contains("minisign public key: D55AF36050FC25EF"), "{text}");
        assert!(minisign_verify::PublicKey::decode(&text).is_ok());
        // Подпись другим ключом этот ключ не принимает.
        let other = throwaway();
        let problem = verify(b"exe", &sign(&other, b"exe"), &key).unwrap_err();
        assert!(problem.contains("не сошлась"), "{problem}");
    }

    #[test]
    fn only_a_signature_by_the_key_is_accepted() {
        let pair = throwaway();
        let data = b"MZ new kassa".to_vec();
        let signature = sign(&pair, &data);
        assert_eq!(verify(&data, &signature, &public(&pair)), Ok(()));
        let mut changed = data.clone();
        changed[0] ^= 1;
        assert!(verify(&changed, &signature, &public(&pair)).unwrap_err().contains("не сошлась"));
        assert!(verify(&data, &sign(&throwaway(), &data), &public(&pair)).unwrap_err().contains("не сошлась"));
        assert!(verify(&data, "не base64", &public(&pair)).unwrap_err().contains("повреждена"));
        assert!(verify(&data, &signature, "AAAA").unwrap_err().contains("ключ"));
    }

    #[test]
    fn the_address_asks_for_the_gpui_release() {
        let endpoint = kassa::update::endpoint("https://ombor.uz");
        let (os, arch) = target();
        assert_eq!(
            address(&endpoint),
            format!("https://ombor.uz/api/v1/kassa/update?version={VERSION}&target={os}&arch={arch}&app=gpui")
        );
        assert!(newer("0.0.10", "0.0.9") && newer("1.0", "0.9.9") && newer("0.1.0", "0.0.4"));
        assert!(!newer("0.0.4", "0.0.4") && !newer("0.0.4.0", "0.0.4") && !newer("0.0.3", "0.0.4"));
    }

    #[test]
    fn check_and_download_a_signed_file_from_the_server() {
        let pair = throwaway();
        let exe = b"MZ\x90\x00 kassa 9.9.9".repeat(5000);
        let signature = sign(&pair, &exe);
        let (answer, served) = (signature.clone(), exe.clone());
        let (address, asked) = stub(move |address| {
            let release = format!(
                r#"{{"version":"9.9.9","notes":"Быстрее","pub_date":"2026-12-16T10:00:00Z","url":"{address}/kassa.exe","signature":"{answer}"}}"#
            );
            let old = format!(r#"{{"version":"0.0.1","notes":null,"url":"{address}/old.exe","signature":"{answer}"}}"#);
            vec![
                (204, "text/plain", vec![]),
                (200, "application/json", release.into_bytes()),
                (200, "application/json", old.into_bytes()),
                (500, "text/plain", b"oops".to_vec()),
                (200, "application/octet-stream", served),
                (404, "text/plain", vec![]),
            ]
        });
        let endpoint = kassa::update::endpoint(&address);
        let updater = SelfUpdate {
            found: Mutex::new(None),
            key: public(&pair),
            dir: scratch("check"),
            restart: Box::new(|| panic!("на этой проверке ничего не ставится")),
        };
        assert_eq!(updater.check(&endpoint), Ok(None));
        let path = asked.recv().unwrap();
        assert!(path.starts_with("/api/v1/kassa/update?version=") && path.ends_with("&app=gpui"), "{path}");
        let update = updater.check(&endpoint).unwrap().unwrap();
        assert_eq!((update.version.as_str(), update.notes.as_str()), ("9.9.9", "Быстрее"));
        // Сервер предлагает версию не новее этой: обновлять нечего, найденное забывается.
        assert_eq!(updater.check(&endpoint), Ok(None));
        assert!(updater.check(&endpoint).unwrap_err().contains("500"));
        let mut chunks = Vec::new();
        let bytes = download(&format!("{address}/kassa.exe"), &mut |n, total| chunks.push((n, total))).unwrap();
        assert_eq!(bytes, exe);
        assert_eq!(chunks.iter().map(|(n, _)| n).sum::<usize>(), exe.len());
        assert!(chunks.iter().all(|(_, total)| *total == Some(exe.len() as u64)));
        assert_eq!(verify(&bytes, &signature, &updater.key), Ok(()));
        assert!(download(&format!("{address}/missing.exe"), &mut |_, _| {}).unwrap_err().contains("404"));
    }

    #[test]
    fn install_refuses_a_file_with_a_wrong_signature() {
        let (pair, stranger) = (throwaway(), throwaway());
        let exe = b"MZ evil".to_vec();
        let served = exe.clone();
        let (address, _) = stub(move |_| vec![(200, "application/octet-stream", served)]);
        let updater = SelfUpdate {
            found: Mutex::new(Some(Release {
                version: "9.9.9".into(),
                notes: None,
                pub_date: None,
                url: format!("{address}/kassa.exe"),
                signature: sign(&stranger, &exe),
            })),
            key: public(&pair),
            dir: scratch("refuse"),
            restart: Box::new(|| panic!("чужая подпись не ставится")),
        };
        let update = Update { version: "9.9.9".into(), notes: String::new() };
        let problem = updater.install(&update, &mut |_, _| {}).unwrap_err();
        assert!(problem.contains("не сошлась"), "{problem}");
        let other = Update { version: "1.2.3".into(), notes: String::new() };
        assert_eq!(updater.install(&other, &mut |_, _| {}).unwrap_err(), "Обновлений нет");
    }

    /// «Программа» для проверки замены: скрипт оболочки (на Windows — тот же код, но с exe).
    #[cfg(unix)]
    fn script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_working_new_version_takes_the_place_and_the_old_one_goes_after_its_first_frame() {
        let dir = scratch("replace");
        let exe = dir.join("Ombor Kassa GPUI.exe");
        script(&exe, "echo old");
        let signal = dir.join("update.started");
        // Новая версия: отвечает в файл из KASSA_UPDATE_SIGNAL и запоминает свои аргументы.
        let new =
            format!("#!/bin/sh\necho \"$@\" > \"{}\"\necho started > \"$KASSA_UPDATE_SIGNAL\"\n", dir.join("args").display());
        let args = [OsString::from("--x"), OsString::from("y z")];
        replace_and_start(&exe, new.as_bytes(), &args, &signal, Duration::from_secs(10)).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), new);
        assert!(std::fs::read_to_string(sibling(&exe, "old")).unwrap().contains("echo old"));
        assert!(!sibling(&exe, "new").exists() && !signal.exists());
        assert_eq!(std::fs::read_to_string(dir.join("args")).unwrap().trim(), "--x y z");
        // Запуск новой версии: до первого кадра рядом .pending, после — ни .old, ни .pending.
        mark_pending(&exe);
        assert!(sibling(&exe, "pending").exists());
        confirm(&exe).unwrap();
        assert!(!sibling(&exe, "old").exists() && !sibling(&exe, "pending").exists());
        // Обычный запуск без .pending ничего не возвращает.
        assert_eq!(roll_back(&exe, &[], &signal), Ok(false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_new_version_that_does_not_start_is_replaced_by_the_old_one() {
        let dir = scratch("broken");
        let exe = dir.join("kassa.exe");
        let signal = dir.join("update.started");
        for (case, new) in [
            ("падает сразу", "#!/bin/sh\nexit 3\n".as_bytes()),
            ("молчит", "#!/bin/sh\nsleep 30\n".as_bytes()),
            ("не программа", b"\x00\x01 garbage".as_slice()),
        ] {
            script(&exe, "echo old");
            let problem = replace_and_start(&exe, new, &[], &signal, Duration::from_secs(2)).unwrap_err();
            assert!(problem.contains("новая версия"), "{case}: {problem}");
            assert!(std::fs::read_to_string(&exe).unwrap().contains("echo old"), "{case}");
            assert!(!sibling(&exe, "old").exists() && !sibling(&exe, "new").exists(), "{case}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_new_version_that_fell_before_its_first_frame_is_rolled_back() {
        let dir = scratch("rollback");
        let exe = dir.join("kassa.exe");
        let signal = dir.join("update.started");
        script(&exe, "echo new");
        let marker = dir.join("old ran");
        script(&sibling(&exe, "old"), &format!("echo ran > \"{}\"", marker.display()));
        mark_pending(&exe);
        assert_eq!(roll_back(&exe, &[], &signal), Ok(true));
        assert!(std::fs::read_to_string(&exe).unwrap().contains("old ran"));
        assert!(std::fs::read_to_string(sibling(&exe, "bad")).unwrap().contains("echo new"));
        assert!(!sibling(&exe, "pending").exists() && !sibling(&exe, "old").exists());
        let started = Instant::now();
        while !marker.exists() {
            assert!(started.elapsed() < Duration::from_secs(10), "прежняя версия не запустилась");
            std::thread::sleep(Duration::from_millis(20));
        }
        // .pending без .old (прежнюю уже удалили) — откатывать нечего, метка убирается.
        std::fs::write(sibling(&exe, "pending"), "x").unwrap();
        assert_eq!(roll_back(&exe, &[], &signal), Ok(false));
        assert!(!sibling(&exe, "pending").exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
