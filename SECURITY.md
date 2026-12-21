# Security Policy

## Supported Versions

Security fixes are released only for the current release line. Before submitting a report, please make sure the issue still reproduces on the latest version from the [releases page](https://github.com/ollezore/OnlineFix-Launcher/releases/latest).

| Version | Supported |
| ------- | --------- |
| 0.4.x (current release line) | :white_check_mark: |
| < 0.4.0 | :x: |

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues or pull requests.**

Instead, report them privately using **GitHub Security Advisories**:
- Open [Report a vulnerability](https://github.com/ollezore/OnlineFix-Launcher/security/advisories/new) (**Security → Advisories → Report a vulnerability**).

To help us investigate quickly, please include:
- Your **OnlineFix-Launcher** version and operating system (Linux distribution or Windows version);
- Step-by-step instructions to reproduce the issue;
- Potential impact (what an attacker could achieve);
- A minimal proof of concept (PoC) or suggested fix, if available.

### What to Expect

1. We will acknowledge receipt of your report within **3–5 days**.
2. We will assess the severity and, once confirmed, work on a fix in a private branch.
3. After releasing the patched version, we will publish the advisory (crediting you if you wish).

## Scope

### In Scope
- Launcher source code (Rust/Tauri backend in `src-tauri/`, frontend in `ui/`, build and packaging scripts).
- Auto-updater mechanism and release signature verification.
- Safe handling of downloaded files and archives (path traversal / zip slip protection, command/argument injection when invoking `7z`, Proton, or system tools).
- Handling of data from external catalogs and the embedded webview (XSS, unauthorized Tauri command invocation, local file disclosure).

### Out of Scope
- Contents of third-party torrents, repacks, games, or online fixes — the launcher does not host or distribute them.
- Security or availability of third-party websites and catalogs (`freetp.org`, `online-fix.me`, `hydralinks.cloud`, etc.).
- Antivirus false positives on third-party online fixes (rather than the launcher binaries themselves).
- Vulnerabilities in third-party software (Steam, Proton, Wine, 7-Zip), unless caused by how the launcher interacts with them.

## User Recommendations

- Download **OnlineFix-Launcher** only from the [official GitHub Releases](https://github.com/ollezore/OnlineFix-Launcher/releases).
- Keep the launcher updated to receive security fixes promptly.
