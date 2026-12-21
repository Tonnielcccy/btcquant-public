# Third-party notices

BTCQuant's [PolyForm Noncommercial License 1.0.0](LICENSE) applies to the project's own code. Other components retain their copyrights, licenses and trademarks.

- **Noto Sans SC**. The Windows desktop includes the unmodified [Noto CJK](https://github.com/notofonts/noto-cjk) font under the SIL Open Font License 1.1. See `assets/fonts/OFL.txt` in the source tree or `OFL.txt` in the archives.
- **Rust**. [Package list and license texts](THIRD_PARTY_RUST.txt) cover normal dependencies of the Windows desktop and Linux server, based on Cargo.lock and the target-specific dependency trees. Where an upstream package offers alternative licenses, the included notices may contain multiple options.
- **Windows Python runtime**. See `runtime/python312/LICENSE.txt` for CPython and its bundled components. Installed Python packages retain notices under `runtime/python312/Lib/site-packages`, including package `.dist-info` license files and metadata. These components are distributed in the Windows archive and setup program.
- **Container images**. The backend includes the [PostgreSQL official image](https://github.com/docker-library/postgres) based on [Alpine Linux](https://pkgs.alpinelinux.org/) and a [Debian](https://www.debian.org/) runtime. See the release manifest for image identifiers. Debian copyright files are under `/usr/share/doc` in the server image. Package metadata and upstream sources are available through [Debian Sources](https://sources.debian.org/), [Alpine aports](https://gitlab.alpinelinux.org/alpine/aports), and [PostgreSQL](https://www.postgresql.org/ftp/source/).
- **System components**. Windows, .NET Framework, WebView2 Runtime, WSL, Ubuntu and Docker Engine are installed separately. Their respective license terms apply.
