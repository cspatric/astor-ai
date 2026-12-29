//! What leaves this computer.

use super::{Known, known, shell::Invocation, verb};
use crate::domain::guardrails::Reason;

const KNOWN: [Known; 13] = [
    (Reason::Publishes, "git", "push send-email"),
    (Reason::Publishes, "npm pnpm yarn bun deno cargo poetry pdm uv flit hatch", "publish unpublish yank"),
    (Reason::Publishes, "gem docker podman helm twine heroku", "push upload"),
    (Reason::Publishes, "gh glab", "close comment create delete edit fork merge rename sync upload"),
    (Reason::Publishes, "terraform tofu pulumi cdk sam serverless sls", "apply deploy destroy remove up"),
    (Reason::Publishes, "kubectl oc helm", "apply create delete exec install patch replace rollout scale upgrade"),
    (Reason::Publishes, "vercel surge", "- deploy promote"),
    (Reason::Publishes, "netlify fly flyctl railway firebase wrangler", "deploy launch publish up"),
    (Reason::Publishes, "aws gcloud az", "cp create delete deploy mv put rb rm run sync terminate up update"),
    (Reason::Publishes, "ngrok cloudflared bore ansible-playbook", ""),
    (Reason::SendsData, "ssh sftp ftp lftp mail mailx sendmail msmtp mutt swaks", ""),
    (Reason::ProbesOthers, "nmap masscan zmap rustscan nikto nuclei wpscan sqlmap gobuster dirb ffuf wfuzz", ""),
    (Reason::ProbesOthers, "hydra medusa john hashcat aircrack-ng msfconsole msfvenom bettercap ettercap hping3", ""),
];

pub fn of_running(line: &[Invocation]) -> Vec<Reason> {
    let mut found: Vec<Reason> = line.iter().flat_map(|one| known(&KNOWN, one)).collect();
    found.extend(line.iter().filter(|one| sends_data(one)).map(|_| Reason::SendsData));
    found
}

fn sends_data(one: &Invocation) -> bool {
    let words = || one.args.iter().map(|word| word.text.as_str());
    let writes = || words().any(|word| ["POST", "PUT", "PATCH", "DELETE"].iter().any(|method| word.ends_with(method)));
    match one.program.as_str() {
        "curl" => {
            const OPTIONS: [&str; 10] = [
                "data",
                "data-ascii",
                "data-binary",
                "data-raw",
                "data-urlencode",
                "form",
                "form-string",
                "json",
                "mail-from",
                "upload-file",
            ];
            // `-G` puts the data in the address of an ordinary question.
            is_far(one) && (one.has("dFT", &OPTIONS) && !one.has("G", &["get"]) || writes())
        }
        "wget" => is_far(one) && (one.has("", &["post-data", "post-file", "body-data", "body-file"]) || writes()),
        "http" | "https" | "xh" => {
            is_far(one) && (writes() || words().any(|word| word.contains('=') && !word.contains("==")))
        }
        "scp" | "rsync" => words().next_back().is_some_and(is_on_another_computer),
        "nc" | "ncat" | "netcat" | "telnet" => is_far(one) && !one.has("lz", &["listen"]),
        "git" => verb(one) == "bundle" && one.fed_by.is_some(),
        _ => false,
    }
}

/// `host:path`, and not `C:` or a path with a colon in it.
fn is_on_another_computer(place: &str) -> bool {
    place.split_once(':').is_some_and(|(host, _)| host.len() > 1 && !host.contains('/'))
        || place.starts_with("rsync://")
}

/// Whether a program talks to another computer, and not to something that is
/// being developed in this one.
pub fn is_far(one: &Invocation) -> bool {
    let mut addresses = one.operands().map(|word| word.text.as_str()).filter(|word| {
        let is_address = word.contains("://") || word.starts_with("localhost") || word.starts_with('$');
        is_address || word.split('/').next().is_some_and(|host| host.contains('.') && !host.starts_with('.'))
    });
    !addresses.next().is_some_and(is_near)
}

fn is_near(address: &str) -> bool {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit('@').next().unwrap_or_default();
    let name = if host.starts_with('[') { host.split(']').next() } else { host.split(':').next() }.unwrap_or_default();
    let is_private = |ip: std::net::Ipv4Addr| ip.is_loopback() || ip.is_private() || ip.is_unspecified();
    name.parse().is_ok_and(is_private)
        || name == "[::1"
        || [".localhost", ".local", ".test", ".internal"].iter().any(|end| name.ends_with(end))
        // Other containers have names like this one.
        || !name.is_empty() && !name.contains(['.', '$'])
}
