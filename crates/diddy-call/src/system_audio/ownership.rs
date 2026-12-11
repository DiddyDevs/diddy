//! Which playback streams of the sound server are Diddy's own. Capturing one
//! would send the call back to the others, so in doubt a stream is left out.

/// Marks Diddy's own connection to the sound server.
pub(super) const CAPTURE_APP_ID: &str = "app.diddy.capture";

/// Where a process is, as far as our PID namespace can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// Diddy or one of its children.
    InTree,
    Outside,
    /// Not visible here.
    Unknown,
}

/// What can be looked up about processes.
pub(super) trait Processes {
    fn place(&self, pid: u32) -> Place;
    /// Whether `pid` runs `binary` (a file name); `None` if it cannot be read.
    fn runs(&self, pid: u32, binary: &str) -> Option<bool>;
}

/// What the sound server says about a playback stream.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Owner<'a> {
    /// `application.id`
    pub app_id: Option<&'a str>,
    /// `application.process.id`: as the client sees itself, in its namespace.
    pub pid: Option<&'a str>,
    /// `pipewire.sec.pid`: from the socket credentials, in the server's
    /// namespace.
    pub sec_pid: Option<&'a str>,
    /// `application.process.binary`
    pub binary: Option<&'a str>,
    /// `application.process.machine_id`
    pub machine_id: Option<&'a str>,
    /// `application.process.host`
    pub host: Option<&'a str>,
    /// `pipewire.client.access`: "flatpak" when pipewire-pulse found a
    /// Flatpak peer.
    pub access: Option<&'a str>,
    /// `pipewire.access.portal.app_id`: the same, newer PipeWire.
    pub portal_app: Option<&'a str>,
}

/// The same facts about Diddy.
#[derive(Clone, Debug)]
pub(super) struct Diddy {
    pub binary: String,
    pub machine_id: String,
    pub host: String,
    /// Whether the PIDs of socket credentials (the sound server's namespace)
    /// mean the same here: yes in the top PID namespace, no in a sandbox;
    /// `None` when that cannot be told.
    pub credentials: Option<bool>,
}

/// Why the stream must not be captured; `None` if it may be.
pub(super) fn exclusion(
    owner: &Owner<'_>,
    diddy: &Diddy,
    processes: &impl Processes,
) -> Option<&'static str> {
    const TREE: &str = "part of Diddy's process tree";
    if owner.app_id == Some(CAPTURE_APP_ID) {
        return Some("Diddy's own stream");
    }
    let credential = parse_pid(owner.sec_pid);
    let reported = parse_pid(owner.pid);
    let binary = owner.binary.filter(|binary| !binary.is_empty());
    let own_binary = Some(diddy.binary.as_str()).filter(|binary| !binary.is_empty());
    if let Some(credential) = credential {
        match diddy.credentials {
            // The kernel's word, in this very namespace: it decides when it
            // resolves. The PID a sandboxed app reports for itself belongs to
            // its own namespace and may collide with one of Diddy's.
            Some(true) => match processes.place(credential) {
                Place::InTree => return Some(TREE),
                Place::Outside => {
                    // A direct client: its credentials decide, whatever PID
                    // it reports for itself.
                    if is_sound_server(credential, processes) == Some(false) {
                        return None;
                    }
                    // pipewire-pulse creates the streams of its clients on
                    // its own connection, so the credentials are the proxy's.
                    // It only says whether the client is a Flatpak, whose
                    // reported PID then says nothing here.
                    if owner.access == Some("flatpak")
                        || owner.portal_app.is_some_and(|app| !app.is_empty())
                    {
                        return None;
                    }
                    // Otherwise the reported PID is the real client. It
                    // counts only when that process runs the binary the
                    // stream names; if that cannot be read, only Diddy's
                    // binary name excludes.
                    if let (Some(reported), Some(binary)) = (reported, binary)
                        && processes.place(reported) == Place::InTree
                    {
                        match processes.runs(reported, binary) {
                            Some(true) => return Some(TREE),
                            None if Some(binary) == own_binary => {
                                return Some("process data unreadable, binary is Diddy's");
                            }
                            _ => {}
                        }
                    }
                    return None;
                }
                Place::Unknown => {}
            },
            // Namespace unknown: either PID in the tree excludes.
            None => {
                if processes.place(credential) == Place::InTree {
                    return Some(TREE);
                }
            }
            Some(false) => {}
        }
    }
    if let Some(reported) = reported {
        match processes.place(reported) {
            Place::InTree => return Some(TREE),
            Place::Outside => return None,
            Place::Unknown => {}
        }
    }
    // Not visible here. A stream of another machine or container cannot be
    // Diddy's.
    let differs = |theirs: Option<&str>, ours: &str| {
        theirs.is_some_and(|theirs| !theirs.is_empty() && !ours.is_empty() && theirs != ours)
    };
    if differs(owner.machine_id, &diddy.machine_id) || differs(owner.host, &diddy.host) {
        return None;
    }
    match (binary, own_binary) {
        (Some(theirs), Some(ours)) if theirs == ours => {
            Some("process not visible here, binary is Diddy's")
        }
        (Some(_), Some(_)) => None,
        _ => Some("owner unknown (no visible process, no binary name)"),
    }
}

fn parse_pid(text: Option<&str>) -> Option<u32> {
    text?.parse().ok().filter(|&pid| pid > 0)
}

/// Whether `pid` is the sound server's PulseAudio proxy: pipewire-pulse, or
/// the pipewire binary it often links to. `None` if that cannot be read.
fn is_sound_server(pid: u32, processes: &impl Processes) -> Option<bool> {
    let pulse = processes.runs(pid, "pipewire-pulse");
    let pipewire = processes.runs(pid, "pipewire");
    if pulse == Some(true) || pipewire == Some(true) {
        Some(true)
    } else {
        pulse.and(pipewire)
    }
}

/// How many PID namespaces a process is in, from the `NSpid:` line of its
/// `/proc/<pid>/status`: one means the top namespace.
pub(super) fn namespace_levels(status: &str) -> Option<usize> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("NSpid:"))
        .map(|pids| pids.split_whitespace().count())
}

/// The parent PID, from `/proc/<pid>/status`.
pub(super) fn parent_pid(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .and_then(|pid| pid.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PIDs 100 to 199 are Diddy's tree, 200 to 299 other visible processes,
    /// the rest unknown.
    struct Fake;

    impl Processes for Fake {
        fn place(&self, pid: u32) -> Place {
            match pid {
                100..200 => Place::InTree,
                200..300 => Place::Outside,
                _ => Place::Unknown,
            }
        }

        fn runs(&self, pid: u32, binary: &str) -> Option<bool> {
            let runs = match pid {
                170 | 171 | 272 => return None,
                150 => "diddy",
                160 => "pacat",
                270 => "pipewire-pulse",
                271 => "pipewire",
                _ => "other",
            };
            Some(runs == binary)
        }
    }

    fn diddy(credentials: Option<bool>) -> Diddy {
        Diddy {
            binary: "diddy".into(),
            machine_id: "machine-a".into(),
            host: "host-a".into(),
            credentials,
        }
    }

    fn stream<'a>(
        pid: Option<&'a str>,
        sec_pid: Option<&'a str>,
        binary: Option<&'a str>,
    ) -> Owner<'a> {
        Owner {
            pid,
            sec_pid,
            binary,
            ..Owner::default()
        }
    }

    fn excluded(pid: Option<&str>, sec_pid: Option<&str>, binary: Option<&str>) -> bool {
        exclusion(&stream(pid, sec_pid, binary), &diddy(Some(true)), &Fake).is_some()
    }

    #[test]
    fn diddy_and_its_children_are_never_captured() {
        let capture = Owner {
            app_id: Some(CAPTURE_APP_ID),
            ..stream(Some("250"), None, Some("x"))
        };
        assert!(exclusion(&capture, &diddy(Some(true)), &Fake).is_some());
        assert!(excluded(Some("150"), None, Some("diddy")));
        // A sandboxed Diddy: the credential PID is the host's, the reported
        // one is Diddy's.
        assert!(excluded(Some("150"), Some("900001"), Some("diddy")));
        assert!(excluded(Some("250"), Some("150"), Some("firefox")));
    }

    #[test]
    fn other_applications_are_captured() {
        assert!(!excluded(Some("250"), None, Some("firefox")));
        // A Flatpak app (own PID namespace): the credentials place it outside.
        assert!(!excluded(Some("2"), Some("260"), Some("spotify")));
        // Not visible here, but another program.
        assert!(!excluded(Some("900002"), None, Some("spotify")));
        assert!(!excluded(Some("900003"), Some("900004"), Some("vlc")));
        // A foreign sandboxed app whose own PID collides with one of Diddy's.
        assert!(!excluded(
            Some("150"),
            Some("260"),
            Some("org.example.Player")
        ));
    }

    #[test]
    fn a_stream_that_cannot_be_told_apart_is_left_out() {
        assert!(excluded(Some("900005"), None, Some("diddy")));
        assert!(excluded(None, None, None));
        assert!(excluded(Some("garbage"), None, None));
        let unknown = Diddy {
            binary: String::new(),
            ..diddy(Some(true))
        };
        assert!(
            exclusion(
                &stream(Some("900006"), None, Some("spotify")),
                &unknown,
                &Fake
            )
            .is_some()
        );
    }

    #[test]
    fn another_machine_or_container_cannot_be_diddy() {
        for owner in [
            Owner {
                machine_id: Some("machine-b"),
                ..stream(Some("900005"), None, Some("diddy"))
            },
            Owner {
                host: Some("host-b"),
                ..stream(Some("900005"), None, Some("diddy"))
            },
        ] {
            assert_eq!(exclusion(&owner, &diddy(Some(true)), &Fake), None);
        }
    }

    #[test]
    fn behind_pipewire_pulse_the_reported_process_decides() {
        // Diddy's own audio through the proxy, under either of its names.
        assert!(excluded(Some("160"), Some("270"), Some("pacat")));
        assert!(excluded(Some("150"), Some("270"), Some("diddy")));
        assert!(excluded(Some("160"), Some("271"), Some("pacat")));
        // A foreign client whose own PID collides with one of Diddy's.
        assert!(!excluded(Some("160"), Some("270"), Some("firefox")));
        assert!(!excluded(Some("150"), Some("270"), None));
        assert!(!excluded(Some("160"), Some("271"), Some("firefox")));
        // A process in the tree that cannot be read: only Diddy's name counts.
        assert!(!excluded(Some("171"), Some("270"), Some("pacat")));
        assert!(excluded(Some("170"), Some("270"), Some("diddy")));
        // A credential process that cannot be read may be the proxy.
        assert!(excluded(Some("160"), Some("272"), Some("pacat")));
        assert!(!excluded(Some("160"), Some("272"), Some("firefox")));
    }

    #[test]
    fn a_flatpak_client_of_the_proxy_is_captured_despite_a_colliding_pid() {
        let diddy = diddy(Some(true));
        let colliding = stream(Some("160"), Some("270"), Some("pacat"));
        for owner in [
            Owner {
                access: Some("flatpak"),
                ..colliding
            },
            Owner {
                portal_app: Some("org.example.Player"),
                ..colliding
            },
        ] {
            assert_eq!(exclusion(&owner, &diddy, &Fake), None);
        }
        let unrestricted = Owner {
            access: Some("unrestricted"),
            ..colliding
        };
        assert!(exclusion(&unrestricted, &diddy, &Fake).is_some());
        // A direct PipeWire client with the same collision.
        assert!(!excluded(Some("160"), Some("260"), Some("pacat")));
    }

    #[test]
    fn credential_pids_are_only_trusted_in_the_servers_namespace() {
        let nested = diddy(Some(false));
        assert!(
            exclusion(
                &stream(Some("150"), Some("260"), Some("diddy")),
                &nested,
                &Fake
            )
            .is_some()
        );
        assert_eq!(
            exclusion(
                &stream(Some("250"), Some("150"), Some("firefox")),
                &nested,
                &Fake
            ),
            None
        );
        let unsure = diddy(None);
        assert!(exclusion(&stream(Some("150"), Some("260"), Some("x")), &unsure, &Fake).is_some());
        assert!(exclusion(&stream(Some("250"), Some("150"), Some("x")), &unsure, &Fake).is_some());
        // Credentials that do not resolve: the reported PID still decides.
        assert!(excluded(
            Some("150"),
            Some("900007"),
            Some("org.example.Player")
        ));
        assert!(!excluded(
            Some("250"),
            Some("900007"),
            Some("org.example.Player")
        ));
    }

    #[test]
    fn proc_status_lines_are_read() {
        let status = "Name:\tdiddy\nPPid:\t4000\nNSpid:\t4242\n";
        assert_eq!(parent_pid(status), Some(4000));
        assert_eq!(namespace_levels(status), Some(1));
        assert_eq!(namespace_levels("NSpid:\t4242\t17\n"), Some(2));
        assert_eq!(namespace_levels("Name:\tx\n"), None);
        assert_eq!(parent_pid("Name:\tx\n"), None);
    }
}
