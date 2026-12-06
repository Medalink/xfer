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
  `"<install dir>\xfer.exe" paste "%V"`. Ctrl+C or Ctrl+X in Explorer, then right-click the destination.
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
  a minimal Automator workflow bundle that runs a shell command calling `xfer`.
- Autostart: `~/Library/LaunchAgents/dev.xfer.daemon.plist` running `xfer serve` at load.

## Linux

- **Drop on the app**, as on Windows.
- **File manager menus**: a Nautilus script `~/.local/share/nautilus/scripts/Paste with xfer`, and a Dolphin service
  menu `~/.local/share/kio/servicemenus/xfer.desktop` with Paste, Copy to and Move to.
- `xfer.desktop` in `~/.local/share/applications` with `MimeType=inode/directory;` is not set as a default handler.
- Autostart: a systemd user unit `~/.config/systemd/user/xfer.service` (`xfer serve`, enabled), or
  `~/.config/autostart/xfer-daemon.desktop` where systemd user sessions are missing.

`xfer integrate status` prints each hook and whether it is in place.
