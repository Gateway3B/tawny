//! The media servers a stream may move between.
//!
//! A stream's address names its server and, in its query, the servers to use
//! when that one fails: `mn` lists the sites (the first is the current one),
//! `mvi` the current server's number and `fvip` the fallbacks'.

fn parameter<'a>(url: &'a reqwest::Url, name: &str) -> Option<std::borrow::Cow<'a, str>> {
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

/// Whether media may be asked for here. Addresses come from extraction and
/// from the server's own redirects, and this client posts a token to them.
pub(crate) fn is_media_server(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| host.ends_with(".googlevideo.com"))
}

/// The same stream on the next server its address names, if one is left.
pub(crate) fn fallback(url: &reqwest::Url) -> Option<reqwest::Url> {
    let host = url.host_str()?;
    let prefix = if host.starts_with("rr") { "rr" } else { "r" };
    let number = |name| parameter(url, name)?.parse::<u32>().ok();
    let (own, others) = (number("mvi")?, number("fvip")?);
    let sites = parameter(url, "mn")?.into_owned();
    let mut sites = sites.split(',');
    let first = sites.next()?;
    let named = |number: u32, site: &str| format!("{prefix}{number}---{site}.googlevideo.com");
    let hosts: Vec<String> = std::iter::once(named(own, first))
        .chain(sites.map(|site| named(others, site)))
        .collect();
    let next = hosts.get(hosts.iter().position(|named| named == host)? + 1)?;
    let mut moved = url.clone();
    moved.set_host(Some(next)).ok()?;
    let count = number("fallback_count").unwrap_or(0) + 1;
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(name, _)| name != "fallback_count")
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    moved
        .query_pairs_mut()
        .clear()
        .extend_pairs(kept)
        .append_pair("fallback_count", &count.to_string());
    Some(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failing_server_is_left_for_the_ones_its_address_names() {
        let first = "https://rr4---sn-aaa.googlevideo.com/videoplayback?mn=sn-aaa%2Csn-bbb%2Csn-ccc&mvi=4&fvip=2&n=x%2By";
        let second = fallback(&first.parse().unwrap()).unwrap();
        assert_eq!(second.host_str(), Some("rr2---sn-bbb.googlevideo.com"));
        assert_eq!(parameter(&second, "n").as_deref(), Some("x+y"));
        assert_eq!(parameter(&second, "fallback_count").as_deref(), Some("1"));
        let third = fallback(&second).unwrap();
        assert_eq!(third.host_str(), Some("rr2---sn-ccc.googlevideo.com"));
        assert_eq!(parameter(&third, "fallback_count").as_deref(), Some("2"));
        assert_eq!(fallback(&third), None);
    }

    #[test]
    fn only_youtubes_media_servers_are_asked() {
        for (url, allowed) in [
            ("https://rr4---sn-aaa.googlevideo.com/videoplayback", true),
            ("http://rr4---sn-aaa.googlevideo.com/videoplayback", false),
            ("https://googlevideo.com.example.org/videoplayback", false),
            ("https://127.0.0.1/videoplayback", false),
        ] {
            assert_eq!(is_media_server(&url.parse().unwrap()), allowed, "{url}");
        }
    }
}
