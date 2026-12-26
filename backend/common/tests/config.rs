//! `kura.toml` loading through the public API, with real files.

use std::{
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    time::Duration,
};

use common::{
    config::{
        ApiConfig, CodecConfig, ConfigError, DEFAULT_TRASH_RETENTION_DAYS, Limits, PublicUrl,
        UploadLimits,
    },
    id::Id,
};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// A temporary folder holding a valid token file, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("kura-config-test-{}", Id::generate()));
        fs::create_dir_all(&dir).expect("create scratch dir");
        fs::write(dir.join("token"), format!("{TOKEN}\n")).expect("write token");
        Self(dir)
    }

    fn token_path(&self) -> String {
        self.0.join("token").display().to_string()
    }

    fn write(&self, toml: &str) -> PathBuf {
        let path = self.0.join("kura.toml");
        fs::write(&path, toml).expect("write kura.toml");
        path
    }

    fn api(&self, toml: &str) -> Result<ApiConfig, ConfigError> {
        ApiConfig::load(&self.write(toml))
    }

    fn codec(&self, toml: &str) -> Result<CodecConfig, ConfigError> {
        CodecConfig::load(&self.write(toml))
    }

    /// The smallest valid `api` file, plus `extra` lines at the top level.
    fn minimal_api(&self, extra: &str) -> String {
        format!(
            "public_url = \"https://photos.example.com\"\n{extra}\n\
             [workers.codec]\ntoken_file = {:?}\n",
            self.token_path()
        )
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn error_text(result: Result<impl std::fmt::Debug, ConfigError>) -> String {
    result.expect_err("the file must be refused").to_string()
}

#[test]
fn api_minimal_file_takes_the_defaults() {
    let scratch = Scratch::new();
    let config = scratch.api(&scratch.minimal_api("")).expect("valid file");
    assert_eq!(config.public_url.as_str(), "https://photos.example.com");
    assert!(config.public_url.is_https(), "https origin");
    assert_eq!(
        config.listen,
        SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 8080)
    );
    assert_eq!(config.lan_url, None);
    assert!(config.trusted_proxies.is_empty(), "no proxies by default");
    assert_eq!(config.data_dir, Path::new("/data"));
    assert_eq!(config.web_dir, Path::new("/usr/share/kura/web"));
    assert_eq!(config.upload_limits, UploadLimits::default());
    assert_eq!(config.limits, Limits::default());
    assert_eq!(config.trash_retention_days, DEFAULT_TRASH_RETENTION_DAYS);
    assert_eq!(config.workers.socket, Path::new("/run/kura/workers.sock"));
    assert_eq!(config.workers.codec_token.as_str(), TOKEN);
}

#[test]
fn api_example_file_is_valid() {
    let scratch = Scratch::new();
    let example = include_str!("../../../deploy/backend/api/kura.example.toml")
        .replace("/run/secrets/codec_token", &scratch.token_path());
    let config = scratch.api(&example).expect("the example must load");
    assert_eq!(
        config.trusted_proxies,
        [IpAddr::V4(Ipv4Addr::new(172, 16, 57, 1))]
    );
    assert_eq!(
        config.limits,
        Limits::default(),
        "the example shows the defaults"
    );
    assert_eq!(
        config.upload_limits,
        UploadLimits::default(),
        "the example shows the defaults"
    );
    assert_eq!(
        config.trash_retention_days, DEFAULT_TRASH_RETENTION_DAYS,
        "the example shows the default"
    );
}

#[test]
fn trash_retention_overrides_the_default() {
    let scratch = Scratch::new();
    for days in [1, 3650] {
        let toml = scratch.minimal_api(&format!("trash_retention_days = {days}"));
        assert_eq!(
            scratch.api(&toml).expect("valid file").trash_retention_days,
            days
        );
    }
}

#[test]
fn upload_limits_override_the_defaults() {
    let scratch = Scratch::new();
    let toml = scratch.minimal_api(
        "max_upload_size = \"512MiB\"\nmin_free_space = \"0MiB\"\nmax_image_pixels = 50000000",
    );
    assert_eq!(
        scratch.api(&toml).expect("valid file").upload_limits,
        UploadLimits {
            max_upload_size: 512 << 20,
            min_free_space: 0,
            max_image_pixels: 50_000_000,
        }
    );
}

#[test]
fn codec_example_file_is_valid() {
    let scratch = Scratch::new();
    let example = include_str!("../../../deploy/backend/codec/kura.example.toml")
        .replace("/run/secrets/codec_token", &scratch.token_path());
    let config = scratch.codec(&example).expect("the example must load");
    assert_eq!(config.concurrency, 4);
    assert_eq!(config.token.as_str(), TOKEN);
}

#[test]
fn codec_minimal_file_takes_the_defaults() {
    let scratch = Scratch::new();
    let config = scratch
        .codec(&format!("token_file = {:?}", scratch.token_path()))
        .expect("valid file");
    assert_eq!(config.api_socket, Path::new("/run/kura/workers.sock"));
    assert_eq!(config.data_dir, Path::new("/data"));
    assert!(
        (1..=64).contains(&config.concurrency),
        "got {}",
        config.concurrency
    );
}

#[test]
fn limits_override_the_defaults() {
    let scratch = Scratch::new();
    let toml = scratch.minimal_api(
        "[limits]\nsessions_per_user = 5\nsession_lifetime_days = 14\napi_keys_per_user = 7\n\
         sse_streams_per_user = 3\nuploads_per_user = 64\njob_deadline = \"20m\"",
    );
    let limits = scratch.api(&toml).expect("valid file").limits;
    assert_eq!(
        limits,
        Limits {
            sessions_per_user: 5,
            session_lifetime_days: 14,
            api_keys_per_user: 7,
            sse_streams_per_user: 3,
            uploads_per_user: 64,
            job_deadline: Duration::from_mins(20),
        }
    );
}

#[test]
fn unknown_keys_are_refused_by_name() {
    let scratch = Scratch::new();
    let top = error_text(scratch.api(&scratch.minimal_api("max_upload_sise = 5")));
    assert!(top.contains("max_upload_sise"), "{top}");
    let nested = error_text(scratch.api(&scratch.minimal_api("[limits]\nalbums_per_usr = 5")));
    assert!(nested.contains("albums_per_usr"), "{nested}");
    let workers = error_text(scratch.api(&scratch.minimal_api("").replace(
        "[workers.codec]",
        "[workers]\nsockett = \"/x\"\n[workers.codec]",
    )));
    assert!(workers.contains("sockett"), "{workers}");
    let codec_worker =
        error_text(scratch.api(&format!("{}token = \"x\"\n", scratch.minimal_api(""))));
    assert!(codec_worker.contains("`token`"), "{codec_worker}");
    let codec = error_text(scratch.codec(&format!(
        "token_file = {:?}\nconcurency = 2",
        scratch.token_path()
    )));
    assert!(codec.contains("concurency"), "{codec}");
}

#[test]
fn invalid_values_name_their_key() {
    let scratch = Scratch::new();
    let cases = [
        ("listen = \"[::]:8080\"", "listen: "),
        ("listen = \"localhost:8080\"", "listen: "),
        (
            "trusted_proxies = [\"10.0.0.1\", \"proxy\"]",
            "trusted_proxies[1]: ",
        ),
        ("data_dir = \"\"", "data_dir: "),
        (
            "[limits]\nsessions_per_user = 0",
            "limits.sessions_per_user: ",
        ),
        (
            "[limits]\nsession_lifetime_days = 366",
            "limits.session_lifetime_days: ",
        ),
        (
            "[limits]\napi_keys_per_user = 0",
            "limits.api_keys_per_user: ",
        ),
        (
            "[limits]\napi_keys_per_user = 1001",
            "limits.api_keys_per_user: ",
        ),
        (
            "[limits]\nsse_streams_per_user = 101",
            "limits.sse_streams_per_user: ",
        ),
        (
            "[limits]\nuploads_per_user = 65",
            "limits.uploads_per_user: ",
        ),
        (
            "[limits]\nuploads_per_user = 0",
            "limits.uploads_per_user: ",
        ),
        ("max_upload_size = \"1023KiB\"", "max_upload_size: "),
        ("max_upload_size = \"2TiB\"", "max_upload_size: "),
        ("max_upload_size = \"10GB\"", "max_upload_size: "),
        ("min_free_space = \"1025GiB\"", "min_free_space: "),
        ("min_free_space = \"-1MiB\"", "min_free_space: "),
        ("max_image_pixels = 999999", "max_image_pixels: "),
        ("max_image_pixels = 1000000001", "max_image_pixels: "),
        ("trash_retention_days = 0", "trash_retention_days: "),
        ("trash_retention_days = 3651", "trash_retention_days: "),
        ("[limits]\njob_deadline = \"7h\"", "limits.job_deadline: "),
        ("[limits]\njob_deadline = \"10\"", "limits.job_deadline: "),
    ];
    for (extra, prefix) in cases {
        let text = error_text(scratch.api(&scratch.minimal_api(extra)));
        assert!(text.starts_with(prefix), "{extra:?}: {text}");
    }
}

#[test]
fn values_of_the_wrong_type_name_their_key() {
    let scratch = Scratch::new();
    for extra in [
        "trash_retention_days = -1",
        "trash_retention_days = 30.5",
        "trash_retention_days = \"30d\"",
    ] {
        let text = error_text(scratch.api(&scratch.minimal_api(extra)));
        assert!(text.contains("trash_retention_days"), "{extra:?}: {text}");
    }
}

#[test]
fn listen_refuses_ipv6_by_saying_so() {
    let scratch = Scratch::new();
    let text = error_text(scratch.api(&scratch.minimal_api("listen = \"[::1]:8080\"")));
    assert!(text.contains("IPv6"), "{text}");
}

#[test]
fn public_url_must_be_an_http_origin() {
    let scratch = Scratch::new();
    for (url, origin) in [
        ("http://localhost:8080", "http://localhost:8080"),
        ("https://photos.example.com/", "https://photos.example.com"),
        (
            "https://photos.example.com:443",
            "https://photos.example.com",
        ),
        (
            "https://fotos.ñandú.example",
            "https://fotos.xn--and-6ma2c.example",
        ),
    ] {
        let toml = scratch
            .minimal_api("")
            .replace("https://photos.example.com", url);
        let config = scratch.api(&toml).expect("an origin must be accepted");
        assert_eq!(config.public_url.as_str(), origin, "input {url}");
    }
    for url in [
        "photos.example.com",
        "ftp://photos.example.com",
        "https://photos.example.com/kura",
        "https://photos.example.com/?a=1",
        "https://photos.example.com/#top",
        "https://user:pass@photos.example.com",
    ] {
        let toml = scratch
            .minimal_api("")
            .replace("https://photos.example.com", url);
        let text = error_text(scratch.api(&toml));
        assert!(text.starts_with("public_url: "), "{url}: {text}");
    }
}

/// The smallest valid `api` file at `public_url`, plus `extra` lines.
fn api_at(scratch: &Scratch, public_url: &str, extra: &str) -> Result<ApiConfig, ConfigError> {
    scratch.api(
        &scratch
            .minimal_api(extra)
            .replace("https://photos.example.com", public_url),
    )
}

#[test]
fn plain_http_takes_only_hosts_of_a_private_network() {
    let scratch = Scratch::new();
    for host in [
        "192.168.1.10",
        "10.0.0.1",
        "172.31.255.255",
        "100.64.0.1",
        "100.127.0.1:8080",
        "kura:8080",
        "KURA",
        "kura.local",
        "photos.home.local:8080",
    ] {
        let url = format!("http://{host}");
        let config = api_at(&scratch, &url, "").expect("allowed as public_url");
        assert!(config.public_url.is_profile_c(), "{url}");
        let lan = api_at(
            &scratch,
            "http://100.100.1.1:9000",
            &format!("lan_url = {url:?}"),
        );
        let lan_url = lan.expect("allowed as lan_url").lan_url.expect("lan_url");
        assert_eq!(lan_url.as_str(), url.to_lowercase());
    }
    for host in [
        "photos.example.com",
        "kura.tail1234.ts.net",
        "kura.lan",
        "kura.",
        ".local",
        "a..local",
        "kura.local.",
        "203.0.113.9",
        "172.32.0.1",
        "100.128.0.1",
        "169.254.1.1",
        "0.0.0.0",
        "[fd7a:115c:a1e0::1]",
    ] {
        let url = format!("http://{host}");
        let text = error_text(api_at(&scratch, &url, ""));
        assert!(text.starts_with("public_url: "), "{url}: {text}");
        let extra = format!("lan_url = {url:?}");
        let text = error_text(api_at(&scratch, "http://kura", &extra));
        assert!(text.starts_with("lan_url: "), "{url}: {text}");
        assert!(text.contains("needs https://"), "what to change: {text}");
    }
}

#[test]
fn lan_url_is_a_second_plain_http_address() {
    let scratch = Scratch::new();
    let same_host = api_at(&scratch, "http://kura", "lan_url = \"http://kura:8080\"");
    assert!(same_host.is_ok(), "another port is another address");
    for (public_url, lan_url, change) in [
        // `localhost` is plain HTTP too, so the message names `public_url`.
        (
            "https://photos.example.com",
            "http://kura",
            "change public_url",
        ),
        ("http://localhost:8080", "http://kura", "change public_url"),
        ("http://127.0.0.1:8080", "http://kura", "change public_url"),
        (
            "http://kura",
            "https://192.168.1.10",
            "must start with http://",
        ),
        (
            "http://kura",
            "http://KURA:80/",
            "must differ from public_url",
        ),
        ("http://kura", "http://localhost", "the host must be"),
        ("http://kura", "http://127.0.0.1", "the host must be"),
        ("http://kura", "192.168.1.10", "not a URL"),
        ("http://kura", "http://kura.local/photos", "must be only"),
    ] {
        let extra = format!("lan_url = {lan_url:?}");
        let text = error_text(api_at(&scratch, public_url, &extra));
        assert!(text.starts_with("lan_url: "), "{lan_url}: {text}");
        assert!(text.contains(change), "{lan_url}: {text}");
    }
}

#[test]
fn trusted_proxies_must_be_empty_over_plain_http() {
    let scratch = Scratch::new();
    let proxies = "trusted_proxies = [\"172.16.57.1\"]";
    let text = error_text(api_at(&scratch, "http://192.168.1.10:8080", proxies));
    assert!(text.starts_with("trusted_proxies: "), "{text}");
    assert!(text.contains("remove it"), "what to change: {text}");
    let empty = api_at(&scratch, "http://192.168.1.10:8080", "trusted_proxies = []");
    assert!(empty.is_ok(), "an empty list is no proxy");
    for public_url in [
        "http://localhost:8080",
        "http://kura.localhost",
        "http://127.0.0.1",
        "http://[::1]:8080",
        "https://203.0.113.9",
    ] {
        let config = api_at(&scratch, public_url, proxies).expect("not Profile C");
        assert!(!config.public_url.is_profile_c(), "{public_url}");
    }
}

#[test]
fn a_host_header_is_compared_without_case_or_default_port() {
    let url = |text: &str| PublicUrl::parse(text).expect("an origin");
    for (address, header, matches) in [
        ("http://kura:8080", "kura:8080", true),
        ("http://kura:8080", "KuRa:8080", true),
        ("http://kura:8080", "kura", false),
        ("http://kura:8080", "kura:80", false),
        ("http://kura:8080", "kura:8080:80", false),
        ("http://kura", "kura", true),
        ("http://kura:80", "KURA:80", true),
        ("http://kura", "kura:80:80", false),
        ("http://kura", "kura:8080", false),
        ("http://kura", "kura.", false),
        ("http://kura", "http://kura", false),
        ("http://kura", "", false),
        ("http://192.168.1.10", "192.168.1.10:80", true),
        ("http://192.168.1.10", "192.168.1.100", false),
    ] {
        assert_eq!(
            url(address).matches_host(header),
            matches,
            "{address}: {header}"
        );
    }
}

#[test]
fn required_keys_are_named_when_missing() {
    let scratch = Scratch::new();
    let text = error_text(scratch.api("[workers.codec]\ntoken_file = \"/x\""));
    assert!(text.contains("public_url"), "{text}");
    let text = error_text(scratch.codec("concurrency = 2"));
    assert!(text.contains("token_file"), "{text}");
}

#[test]
fn socket_paths_must_not_be_empty() {
    let scratch = Scratch::new();
    let api = scratch.minimal_api("").replace(
        "[workers.codec]",
        "[workers]\nsocket = \"\"\n[workers.codec]",
    );
    assert_eq!(
        error_text(scratch.api(&api)),
        "workers.socket: must not be empty"
    );
    let codec = format!("token_file = {:?}\napi_socket = \"\"", scratch.token_path());
    assert_eq!(
        error_text(scratch.codec(&codec)),
        "api_socket: must not be empty"
    );
}

#[test]
fn concurrency_is_bounded_by_the_claim_slots() {
    let scratch = Scratch::new();
    for value in [0, 65] {
        let text = error_text(scratch.codec(&format!(
            "token_file = {:?}\nconcurrency = {value}",
            scratch.token_path()
        )));
        assert!(text.starts_with("concurrency: "), "{value}: {text}");
    }
}

#[test]
fn token_files_are_checked_at_load() {
    let scratch = Scratch::new();
    let short = scratch.0.join("short");
    fs::write(&short, "abcd").expect("write short token");
    let toml = scratch
        .minimal_api("")
        .replace(&scratch.token_path(), &short.display().to_string());
    let text = error_text(scratch.api(&toml));
    assert!(text.starts_with("workers.codec.token_file: "), "{text}");

    let empty = scratch
        .minimal_api("")
        .replace(&format!("{:?}", scratch.token_path()), "\"\"");
    let text = error_text(scratch.api(&empty));
    assert_eq!(text, "workers.codec.token_file: must not be empty");

    let missing = scratch
        .minimal_api("")
        .replace(&scratch.token_path(), "/nonexistent/token");
    let text = error_text(scratch.api(&missing));
    assert!(
        text.starts_with("workers.codec.token_file: cannot read"),
        "{text}"
    );
}

#[test]
fn an_unreadable_config_file_names_its_path() {
    let text = error_text(ApiConfig::load(Path::new("/nonexistent/kura.toml")));
    assert!(text.contains("/nonexistent/kura.toml"), "{text}");
}
