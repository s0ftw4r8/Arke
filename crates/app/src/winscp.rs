//! Reading saved sessions out of a WinSCP configuration file (`WinSCP.ini`).
//!
//! WinSCP keeps every site as an INI section named after its folder and name:
//! `[Sessions\Work\Servers\nas]`. The folder part is what Arke's Network section groups by, so an
//! import keeps the tree the user built in WinSCP. Passwords are never read: WinSCP encrypts them
//! with its own key, and Arke keeps its own in Windows Credential Manager.

use std::path::{Path, PathBuf};

use arke_core::remote::{RemoteUrl, Scheme};

/// One WinSCP site that Arke can save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Session {
    /// The URL in Arke's canonical form.
    pub(crate) url: PathBuf,
    /// The private key file, if the site uses one.
    pub(crate) key_file: Option<PathBuf>,
    /// The WinSCP folder, `/`-separated; `None` for a site at the top.
    pub(crate) folder: Option<String>,
}

/// What a configuration file held: the sites Arke can open, and how many it can't (FTP, S3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Parsed {
    pub(crate) sessions: Vec<Session>,
    pub(crate) unsupported: usize,
}

/// Where WinSCP usually keeps its INI file, for the Open dialog to start in.
pub(crate) fn default_folder() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata))
}

/// The folder shown in the Network section: separators become `/`, empty and `.` parts vanish,
/// and `..` goes back one. `None` when nothing is left (the top of the section).
pub(crate) fn normalize_folder(folder: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in folder.split(['/', '\\']) {
        match part.trim() {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Reads every `[Sessions\…]` section of a WinSCP INI file.
pub(crate) fn parse(text: &str) -> Parsed {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut parsed = Parsed::default();
    let mut section: Option<String> = None;
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if let Some(name) = section.take() {
                read_section(&name, &fields, &mut parsed);
            }
            fields.clear();
            section = Some(line[1..line.len() - 1].to_owned());
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if section.is_some() {
            fields.push((key.trim().to_owned(), value.trim().to_owned()));
        }
    }
    if let Some(name) = section {
        read_section(&name, &fields, &mut parsed);
    }
    parsed
}

/// Adds the site in `section` to `parsed`, if it has a host and a protocol Arke can open.
fn read_section(section: &str, fields: &[(String, String)], parsed: &mut Parsed) {
    let Some(name) = section.strip_prefix("Sessions\\") else {
        return;
    };
    if name.is_empty() {
        return;
    }
    let (folder, site) = match name.rsplit_once('\\') {
        Some((folder, site)) => (Some(decode(folder)), site),
        None => (None, name),
    };
    // WinSCP's own template, not a site.
    if site == "Default Settings" {
        return;
    }
    let field = |key: &str| {
        fields
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    };
    let Some(host) = field("HostName").filter(|host| !host.is_empty()) else {
        return;
    };
    let protocol = field("FSProtocol")
        .and_then(|value| value.parse::<u8>().ok())
        .unwrap_or(2);
    let Some(scheme) = scheme(protocol) else {
        parsed.unsupported += 1;
        return;
    };
    let port = field("PortNumber").and_then(|value| value.parse::<u16>().ok());
    let (user, host) = split_user(field("UserName"), host);
    // WebDAV is plain http or https by WinSCP's `Ftps` (0: none); FTP and S3 use it too.
    let scheme = if scheme.is_dav() {
        let tls = field("Ftps")
            .and_then(|value| value.parse::<u8>().ok())
            .is_some_and(|ftps| ftps != 0);
        if tls { Scheme::Davs } else { Scheme::Dav }
    } else {
        scheme
    };
    let port = port
        .filter(|port| *port != 0)
        .unwrap_or_else(|| scheme.default_port());
    let path = remote_path(field("RemoteDirectory"));
    let url = RemoteUrl {
        scheme,
        user,
        host: host.to_ascii_lowercase(),
        port,
        path,
    }
    .to_path();
    let key_file = field("PublicKeyFile")
        .filter(|key| !key.is_empty())
        .map(PathBuf::from);
    parsed.sessions.push(Session {
        url,
        key_file,
        folder: folder.and_then(|folder| normalize_folder(&folder)),
    });
}

/// WinSCP's `FSProtocol` values (`SessionData.h`): SCP, SFTP, SFTP-only, FTP, WebDAV, S3.
const fn scheme(protocol: u8) -> Option<Scheme> {
    match protocol {
        // SCP and its SFTP fallback both speak SSH; Arke opens them over SFTP.
        0..=2 => Some(Scheme::Sftp),
        // WebDAV; `Ftps` says whether it is https.
        6 => Some(Scheme::Davs),
        // FTP and S3 have no Arke equivalent, and neither has anything unknown.
        _ => None,
    }
}

/// `UserName` wins; a `user@host` in `HostName` is taken apart when it is empty.
fn split_user(user: Option<&str>, host: &str) -> (Option<String>, String) {
    if let Some(user) = user.filter(|user| !user.is_empty()) {
        return (Some(user.to_owned()), host.to_owned());
    }
    match host.rsplit_once('@') {
        Some((user, host)) if !user.is_empty() && !host.is_empty() => {
            (Some(user.to_owned()), host.to_owned())
        }
        _ => (None, host.to_owned()),
    }
}

/// A WinSCP remote directory as an absolute `/` path.
fn remote_path(directory: Option<&str>) -> String {
    let Some(directory) = directory else {
        return "/".to_owned();
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in directory.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    if parts.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", parts.join("/"))
    }
}

/// Percent escapes in section names (WinSCP writes `%XX` for characters an INI name can't hold).
fn decode(text: &str) -> String {
    percent_encoding::percent_decode_str(text)
        .decode_utf8()
        .map_or_else(|_| text.to_owned(), std::borrow::Cow::into_owned)
}

/// Reads `path` (the import does it on a background thread).
pub(crate) fn read(path: &Path) -> std::io::Result<Parsed> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(parse(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_normalized() {
        assert_eq!(normalize_folder(""), None);
        assert_eq!(normalize_folder(" / "), None);
        assert_eq!(normalize_folder("Work").as_deref(), Some("Work"));
        assert_eq!(
            normalize_folder(r"Work\Europe / Servers\..\Asia").as_deref(),
            Some("Work/Europe/Asia")
        );
    }

    #[test]
    fn sites_keep_their_winscp_folder_and_protocol() {
        let ini = r"
[Sessions\Work\Europe\nas]
HostName=nas.example.com
UserName=alice
PortNumber=2222
FSProtocol=2
RemoteDirectory=/srv/files
PublicKeyFile=C:\keys\id_ed25519

[Sessions\Root]
HostName=root.example.com
UserName=bob
FSProtocol=2
RemoteDirectory=/

[Sessions\Web]
HostName=dav.example.com
UserName=carol
FSProtocol=6
PortNumber=443
Ftps=2
RemoteDirectory=/docs

[Sessions\Ftp]
HostName=ftp.example.com
FSProtocol=5
";
        let parsed = parse(ini);
        assert_eq!(parsed.unsupported, 1);
        assert_eq!(
            parsed.sessions,
            [
                Session {
                    url: PathBuf::from("sftp://alice@nas.example.com:2222/srv/files"),
                    key_file: Some(PathBuf::from(r"C:\keys\id_ed25519")),
                    folder: Some("Work/Europe".into()),
                },
                Session {
                    url: PathBuf::from("sftp://bob@root.example.com"),
                    key_file: None,
                    folder: None,
                },
                Session {
                    url: PathBuf::from("https://carol@dav.example.com/docs"),
                    key_file: None,
                    folder: None,
                },
            ]
        );
    }

    #[test]
    fn a_user_in_the_host_is_taken_apart_and_other_sections_are_ignored() {
        let ini = r"
[Configuration\Interface]
Locale=1033

[Sessions\team@host]
HostName=team@host
FSProtocol=2
";
        let parsed = parse(ini);
        assert_eq!(parsed.sessions.len(), 1);
        assert_eq!(parsed.sessions[0].url, PathBuf::from("sftp://team@host"));
    }

    #[test]
    fn webdav_follows_winscp_tls_and_default_ports() {
        let ini = r"
[Sessions\Secure]
HostName=dav.example.com
UserName=ann
FSProtocol=6
Ftps=2

[Sessions\Plain]
HostName=dav.example.com
UserName=bob
FSProtocol=6
Ftps=0
PortNumber=8080

[Sessions\PlainDefault]
HostName=dav.example.com
FSProtocol=6
";
        let parsed = parse(ini);
        let urls: Vec<String> = parsed
            .sessions
            .iter()
            .map(|s| s.url.display().to_string())
            .collect();
        assert_eq!(
            urls,
            [
                "https://ann@dav.example.com",
                "http://bob@dav.example.com:8080",
                "http://dav.example.com",
            ]
        );
    }

    #[test]
    fn malformed_lines_and_sites_without_a_host_are_skipped() {
        let ini = r"
[Sessions\Broken
HostName=ignored.example.com
FSProtocol=2

[Sessions\NoHost]
UserName=someone
FSProtocol=2

[Sessions\Good]
HostName=good.example.com
FSProtocol=2
";
        let parsed = parse(ini);
        assert_eq!(parsed.sessions.len(), 1);
        assert_eq!(
            parsed.sessions[0].url,
            PathBuf::from("sftp://good.example.com")
        );
    }
}
