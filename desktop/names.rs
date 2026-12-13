//! Display hints only. Pairing and permissions never depend on device names.
use std::{net::Ipv4Addr, time::Duration};
use tokio::sync::Semaphore;

// Keep the permit in the blocking task: timing out a system call cannot stop it.
static LOOKUPS: Semaphore = Semaphore::const_new(crate::room::CAP);

// Never include this in discovery packets, unauthenticated pages or logs.
pub fn host_name() -> Option<String> {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok()?;
    #[cfg(target_os = "macos")]
    let name = {
        let output = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout).ok()?
    };
    let text = name.trim();
    crate::room::clean(text, 255).then(|| text.to_string())
}

pub async fn resolve(ip: Ipv4Addr) -> Option<String> {
    if !ip.is_private() {
        return None;
    }
    let permit = LOOKUPS.try_acquire().ok()?;
    let lookup = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        reverse(ip)
    });
    let host = tokio::time::timeout(Duration::from_secs(2), lookup)
        .await
        .ok()?
        .ok()??;
    hostname(&host).map(str::to_owned)
}

pub fn label(value: &str) -> Option<&str> {
    let text = value.trim();
    if !crate::room::clean(text, 24) || matches!(text, "我" | "主机") {
        return None;
    }
    Some(text)
}

pub fn model(value: &str) -> Option<&str> {
    let text = label(value)?;
    if !text.chars().any(char::is_alphanumeric)
        || !text
            .chars()
            .all(|c| c.is_alphanumeric() || " .-_+()'’".contains(c))
        || matches!(
            text.to_ascii_lowercase().as_str(),
            "k" | "android"
                | "android phone"
                | "iphone"
                | "ipad"
                | "mobile"
                | "phone"
                | "tablet"
                | "unknown"
                | "generic"
                | "null"
                | "undefined"
                | "localhost"
                | "device"
        )
        || text.parse::<Ipv4Addr>().is_ok()
    {
        return None;
    }
    Some(text)
}

fn hostname(value: &str) -> Option<&str> {
    // Do not display a private DNS suffix, numeric address, or a placeholder.
    let first = value.trim_end_matches('.').split('.').next()?;
    if !first.chars().any(char::is_alphabetic)
        || first.to_ascii_lowercase().starts_with("ip-")
        || matches!(
            first.to_ascii_lowercase().as_str(),
            "router" | "gateway" | "localhost" | "broadcasthost" | "localhost6"
        )
    {
        return None;
    }
    model(first)
}

#[cfg(target_os = "macos")]
fn reverse(ip: Ipv4Addr) -> Option<String> {
    let address = libc::sockaddr_in {
        sin_len: size_of::<libc::sockaddr_in>() as u8,
        sin_family: libc::AF_INET as u8,
        sin_port: 0,
        sin_addr: libc::in_addr {
            s_addr: u32::from_ne_bytes(ip.octets()),
        },
        sin_zero: [0; 8],
    };
    let mut buffer = [0u8; 1025];
    // Both buffers outlive getnameinfo. Port/service resolution is disabled.
    let status = unsafe {
        libc::getnameinfo(
            std::ptr::from_ref(&address).cast(),
            size_of_val(&address) as _,
            buffer.as_mut_ptr().cast(),
            buffer.len() as _,
            std::ptr::null_mut(),
            0,
            libc::NI_NAMEREQD,
        )
    };
    if status != 0 {
        return None;
    }
    Some(
        std::ffi::CStr::from_bytes_until_nul(&buffer)
            .ok()?
            .to_str()
            .ok()?
            .to_owned(),
    )
}

#[cfg(windows)]
fn reverse(ip: Ipv4Addr) -> Option<String> {
    use windows_sys::Win32::Networking::WinSock::*;
    let address = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_addr: IN_ADDR {
            S_un: IN_ADDR_0 {
                S_addr: u32::from_ne_bytes(ip.octets()),
            },
        },
        ..Default::default()
    };
    let mut buffer = [0u16; 1025];
    // The listener has initialized Winsock. GetNameInfoW counts UTF-16 code units.
    let status = unsafe {
        GetNameInfoW(
            std::ptr::from_ref(&address).cast(),
            size_of_val(&address) as _,
            buffer.as_mut_ptr(),
            buffer.len() as _,
            std::ptr::null_mut(),
            0,
            NI_NAMEREQD as i32,
        )
    };
    if status != 0 {
        return None;
    }
    String::from_utf16(&buffer[..buffer.iter().position(|&c| c == 0)?]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(target_os = "macos")]
    fn resolve_loopback_with_system_api() {
        // Confirm socket address byte order without querying any LAN peer.
        let name = reverse(Ipv4Addr::LOCALHOST);
        assert!(name.is_some_and(|host| !host.is_empty()));
    }
    #[test]
    fn usable_hints_only() {
        assert_eq!(hostname("小宋的-iPhone.local."), Some("小宋的-iPhone"));
        assert_eq!(model(" Pixel 9 Pro "), Some("Pixel 9 Pro"));
        for bad in [
            "K",
            "iPhone.local",
            "localhost",
            "10.0.0.2",
            "ip-10-1-2-3.lan",
            "主机",
            "a\u{202e}b",
            "a\nb",
            "<b>phone</b>",
            "abcdefghijklmnopqrstuvwxyz",
        ] {
            assert!(hostname(bad).is_none());
        }
    }
}
