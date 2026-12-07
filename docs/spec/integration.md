# Where xfer hooks in

Every hook ends in the same place: an `xfer` command line that hands the paths to the daemon and returns. No hook does
any copying itself.

## Windows

- **Right-drag**: `crates/xfer-shell` is a COM DLL (`cdylib`) registered as a `DragDropHandler` for `Directory`,
  `Drive` and `Folder`. Right-dragging files onto a folder or drive in Explorer shows **xfer copy here** and **xfer move
  here** above Explorer's own items. Choosing one writes the dropped paths (from `CF_HDROP`) to a list file in
  `%TEMP%` and starts `xfer.exe add --list-file <file> --dest <folder> --copy|--move` with `CreateProcessW` and
  `CREATE_NO_WINDOW`. The DLL runs inside `explorer.exe`, so every exported function and COM method is wrapped in
  `catch_unwind`, returns an `HRESULT` on any failure, allocates nothing global beyond its class factory, and does no
  file I/O except writing the list file.
- **Paste**: a classic verb on `Directory\Background` and `Directory` named **Paste with xfer**, running
  `"<install dir>\xfer.exe" paste "%V\."`. Ctrl+C or Ctrl+X in Explorer, then right-click the destination. The `\.`
  matters: for a drive root Explorer expands `%V` to `E:\`, and `"E:\"` reaches `xfer` as `E:"` because `\"` is an
  escaped quote. `E:\\.` and `C:\Users\me\.` parse unchanged and name the same folders; `xfer paste` takes the path
  as given and lets `Path` normalise it.
- **Drop on the app**: dropping files on the xfer window asks for the destination (recent destinations first, then a
  folder picker) and Copy or Move.
- Registration is per user, under `HKCU\Software\Classes` only (`CLSID\{...}\InprocServer32` with
  `ThreadingModel=Apartment`, `Directory\shellex\DragDropHandlers\xfer`, `Drive\...`, `Folder\...`, and the `shell`
  verbs). `xfer integrate install` writes it and calls `SHChangeNotify(SHCNE_ASSOCCHANGED)`; `uninstall` removes
  exactly the keys it wrote. The installer runs both.
- **Left-drag stays Explorer's.** Replacing the default drag-and-drop copy means injecting into `explorer.exe`; xfer
  does not do that.
- Autostart: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\xfer` = `"<install dir>\xfer.exe" serve`.

## macOS

- **Drop on the app or its Dock icon**: the bundle declares `CFBundleDocumentTypes` for `public.item` and
  `public.folder`, so files dropped on the Dock icon open the destination prompt.
- **Finder Quick Actions** in `~/Library/Services`: **Copy with xfer** and **Move with xfer** (selected items, then a
  destination prompt in the app), and **Paste with xfer** (a selected folder receives the pasteboard's files). Each is
  a minimal Automator workflow bundle that runs a shell command calling `xfer`: `xfer prompt --copy <items>`,
  `xfer prompt --move <items>` and `xfer paste <folder>` (`docs/spec/ipc.md`).
- Autostart: `~/Library/LaunchAgents/dev.xfer.daemon.plist` running `xfer serve` at load.

## Linux

- **Drop on the app**, as on Windows.
- **File manager menus**: a Nautilus script `~/.local/share/nautilus/scripts/Paste with xfer`, and two Dolphin service
  menus in `~/.local/share/kio/servicemenus/`: `xfer-paste.desktop` (Paste, on folders) and `xfer-transfer.desktop`
  (Copy to and Move to, on any selection; they run `xfer prompt`). A service menu applies one `MimeType` list to all
  its actions, so Paste, which only makes sense on a folder, cannot share a file with the other two.
- Paths follow `XDG_DATA_HOME` and `XDG_CONFIG_HOME`.
- `xfer.desktop` in `~/.local/share/applications` (`Exec=xfer prompt %F`, `MimeType=inode/directory;`) puts xfer in the
  "Open With" list. It is not set as a default handler.
- Autostart: a systemd user unit `~/.config/systemd/user/xfer.service` (`xfer serve`, enabled), or
  `~/.config/autostart/xfer-daemon.desktop` where systemd user sessions are missing.

`xfer integrate status` prints each hook and whether it is in place.

`install` never starts or reloads a service manager (`launchctl`, `systemctl`): autostart takes effect at the next login.
On Linux it enables the systemd unit by writing the `default.target.wants` link itself. `install` fails on Windows when
`xfer_shell.dll` is not beside `xfer.exe`, before it writes anything.
