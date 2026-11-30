# Separate Wayland kiosk prototype

This variant replaces only the desktop/session startup layer. It keeps the Debian live boot, unprivileged `appliance` account, existing Rust AI Appliance Console, llama.cpp CPU runtime, model/profile behavior, loopback API, optional MCP mode, and current graphics/runtime package selections.

## Startup design

`greetd` takes over tty1 and starts the unchanged GUI through `Cage`, a Wayland kiosk compositor that presents one maximized application. The app runs as the existing `appliance` user. If the kiosk session exits, `greetd` falls back to its included text greeter. This remains a normal compositor-based GUI session; it is not a framebuffer-only or direct DRM/KMS application.

The variant removes the Xorg server, LightDM, its GTK greeter, Openbox, and the Openbox-only `python3-xdg` helper. The Rust binary is not rebuilt with different features: its Wayland and X11 support remains enabled, and the X11 keymap runtime library stays available. Debian Trixie's `cage` package depends on XWayland, so this removes the full Xorg desktop stack, not every X protocol component.

Configuration sources live under this directory. The package list is a variant copy of the existing appliance list with only the desktop/session choices changed. The base `config/`, both existing ISO files, and the N4000-focused build are not used as the variant's live-build workspace.

## Build and verify

From the project root, run:

```sh
scripts/build-wayland-kiosk-image.sh
scripts/verify-wayland-kiosk-image.sh stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso
```

The builder creates a disposable isolated live-build workspace, uses the already-built app/runtime when present (otherwise it builds them), verifies the resulting image, and only then moves it to the distinct output name. It refuses to overwrite any existing output and explicitly rejects either protected ISO path. The build still requires the normal Trixie live-build prerequisites, network access to Debian package mirrors if packages are not cached, and `sudo` for live-build.

Static ISO verification checks BIOS/UEFI boot metadata, the default volatile and opt-in persistence entries, the kiosk startup files, required app/runtime artifacts and license notices, and the absence of the full Xorg/LightDM/Openbox desktop packages. It does not prove the image boots on a particular physical device. Any runtime boot test must be done in a separate virtual machine; do not use the N4000 laptop as a test target.

## Design references

- [Debian Trixie Cage package](https://packages.debian.org/trixie/amd64/cage): describes Cage as a single-application Wayland kiosk compositor; its package depends on XWayland.
- [Cage manual for Trixie](https://manpages.debian.org/trixie/cage/cage.1.en.html): documents `-s` for allowing VT switching and the application command syntax.
- [greetd configuration manual for Trixie](https://manpages.debian.org/trixie/greetd/greetd.5.en.html): documents tty selection, greeter and one-time initial auto-login session.
- [greetd text greeter manual for Trixie](https://manpages.debian.org/trixie/greetd/agreety.1.en.html): documents its text fallback and `--cmd` option.
