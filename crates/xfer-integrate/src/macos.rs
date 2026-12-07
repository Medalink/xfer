use std::path::{Path, PathBuf};
use std::process::Command;

use crate::files::{self, Hook, Part};
use crate::text::{bytes_path, exe_text, percent_decode, sh_quote, xml_escape};
use crate::{ClipboardOp, Error, HookStatus};

const LAUNCH_AGENT_LABEL: &str = "dev.xfer.daemon";
const PLACEHOLDER_EXE: &str = "/usr/local/bin/xfer";
const PLIST_HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
    <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n";

const PASTEBOARD_SCRIPT: &str = "ObjC.import('AppKit');\n\
    const urls = $.NSPasteboard.generalPasteboard.readObjectsForClassesOptions(\
    $.NSArray.arrayWithObject($.NSURL), $({ NSPasteboardURLReadingFileURLsOnlyKey: true }));\n\
    const lines = [];\n\
    if (urls) { for (let i = 0; i < urls.count; i++) { lines.push(encodeURIComponent(ObjC.unwrap(urls.objectAtIndex(i).path))); } }\n\
    lines.join('\\n');";

struct QuickAction {
    name: &'static str,
    uuid: &'static str,
    input_uuid: &'static str,
    output_uuid: &'static str,
    send_types: &'static str,
    command: fn(&str) -> String,
}

const QUICK_ACTIONS: [QuickAction; 3] = [
    QuickAction {
        name: "Copy with xfer",
        uuid: "6D0F1E52-3A47-4B9C-8E21-5C7A90B1D2A1",
        input_uuid: "6D0F1E52-3A47-4B9C-8E21-5C7A90B1D2A2",
        output_uuid: "6D0F1E52-3A47-4B9C-8E21-5C7A90B1D2A3",
        send_types: "public.item",
        command: |exe| format!("exec {} prompt --copy \"$@\"", sh_quote(exe)),
    },
    QuickAction {
        name: "Move with xfer",
        uuid: "6D0F1E52-3A47-4B9C-8E21-5C7A90B1D2B1",
        input_uuid: "6D0F1E52-3A47-4B9C-8E21-5C7A90B1D2B2",
        output_uuid: "6D0F1E52-3A47-4B9C-8E21-5C7A90B1D2B3",
        send_types: "public.item",
        command: |exe| format!("exec {} prompt --move \"$@\"", sh_quote(exe)),
    },
    QuickAction {
        name: "Paste with xfer",
        uuid: "6D0F1E52-3A47-4B9C-8E21-5C7A90B1D2C1",
        input_uuid: "6D0F1E52-3A47-4B9C-8E21-5C7A90B1D2C2",
        output_uuid: "6D0F1E52-3A47-4B9C-8E21-5C7A90B1D2C3",
        send_types: "public.folder",
        command: |exe| format!("exec {} paste \"$1\"", sh_quote(exe)),
    },
];

fn info_plist(action: &QuickAction) -> String {
    format!(
        "{PLIST_HEAD}<plist version=\"1.0\">\n<dict>\n\
         \t<key>NSServices</key>\n\t<array>\n\t\t<dict>\n\
         \t\t\t<key>NSMenuItem</key>\n\t\t\t<dict>\n\t\t\t\t<key>default</key>\n\t\t\t\t<string>{name}</string>\n\t\t\t</dict>\n\
         \t\t\t<key>NSMessage</key>\n\t\t\t<string>runWorkflowAsService</string>\n\
         \t\t\t<key>NSRequiredContext</key>\n\t\t\t<dict>\n\t\t\t\t<key>NSApplicationIdentifier</key>\n\t\t\t\t<string>com.apple.finder</string>\n\t\t\t</dict>\n\
         \t\t\t<key>NSSendFileTypes</key>\n\t\t\t<array>\n\t\t\t\t<string>{types}</string>\n\t\t\t</array>\n\
         \t\t</dict>\n\t</array>\n</dict>\n</plist>\n",
        name = xml_escape(action.name),
        types = action.send_types,
    )
}

fn workflow_document(action: &QuickAction, exe: &str) -> String {
    format!(
        "{PLIST_HEAD}<plist version=\"1.0\">\n<dict>\n\
         \t<key>AMApplicationBuild</key>\n\t<string>523</string>\n\
         \t<key>AMApplicationVersion</key>\n\t<string>2.10</string>\n\
         \t<key>AMDocumentVersion</key>\n\t<string>2</string>\n\
         \t<key>actions</key>\n\t<array>\n\t\t<dict>\n\t\t\t<key>action</key>\n\t\t\t<dict>\n\
         \t\t\t\t<key>AMAccepts</key>\n\t\t\t\t<dict>\n\t\t\t\t\t<key>Container</key>\n\t\t\t\t\t<string>List</string>\n\t\t\t\t\t<key>Optional</key>\n\t\t\t\t\t<true/>\n\t\t\t\t\t<key>Types</key>\n\t\t\t\t\t<array>\n\t\t\t\t\t\t<string>com.apple.cocoa.string</string>\n\t\t\t\t\t</array>\n\t\t\t\t</dict>\n\
         \t\t\t\t<key>AMActionVersion</key>\n\t\t\t\t<string>2.0.3</string>\n\
         \t\t\t\t<key>AMApplication</key>\n\t\t\t\t<array>\n\t\t\t\t\t<string>Automator</string>\n\t\t\t\t</array>\n\
         \t\t\t\t<key>AMParameterProperties</key>\n\t\t\t\t<dict>\n\t\t\t\t\t<key>COMMAND_STRING</key>\n\t\t\t\t\t<dict/>\n\t\t\t\t\t<key>CheckedForUserDefaultShell</key>\n\t\t\t\t\t<dict/>\n\t\t\t\t\t<key>inputMethod</key>\n\t\t\t\t\t<dict/>\n\t\t\t\t\t<key>shell</key>\n\t\t\t\t\t<dict/>\n\t\t\t\t\t<key>source</key>\n\t\t\t\t\t<dict/>\n\t\t\t\t</dict>\n\
         \t\t\t\t<key>AMProvides</key>\n\t\t\t\t<dict>\n\t\t\t\t\t<key>Container</key>\n\t\t\t\t\t<string>List</string>\n\t\t\t\t\t<key>Types</key>\n\t\t\t\t\t<array>\n\t\t\t\t\t\t<string>com.apple.cocoa.string</string>\n\t\t\t\t\t</array>\n\t\t\t\t</dict>\n\
         \t\t\t\t<key>ActionBundlePath</key>\n\t\t\t\t<string>/System/Library/Automator/Run Shell Script.action</string>\n\
         \t\t\t\t<key>ActionName</key>\n\t\t\t\t<string>Run Shell Script</string>\n\
         \t\t\t\t<key>ActionParameters</key>\n\t\t\t\t<dict>\n\
         \t\t\t\t\t<key>COMMAND_STRING</key>\n\t\t\t\t\t<string>{command}</string>\n\
         \t\t\t\t\t<key>CheckedForUserDefaultShell</key>\n\t\t\t\t\t<true/>\n\
         \t\t\t\t\t<key>inputMethod</key>\n\t\t\t\t\t<integer>1</integer>\n\
         \t\t\t\t\t<key>shell</key>\n\t\t\t\t\t<string>/bin/zsh</string>\n\
         \t\t\t\t\t<key>source</key>\n\t\t\t\t\t<string></string>\n\
         \t\t\t\t</dict>\n\
         \t\t\t\t<key>BundleIdentifier</key>\n\t\t\t\t<string>com.apple.RunShellScript</string>\n\
         \t\t\t\t<key>CFBundleVersion</key>\n\t\t\t\t<string>2.0.3</string>\n\
         \t\t\t\t<key>CanShowSelectedItemsWhenRun</key>\n\t\t\t\t<false/>\n\
         \t\t\t\t<key>CanShowWhenRun</key>\n\t\t\t\t<true/>\n\
         \t\t\t\t<key>Category</key>\n\t\t\t\t<array>\n\t\t\t\t\t<string>AMCategoryUtilities</string>\n\t\t\t\t</array>\n\
         \t\t\t\t<key>Class Name</key>\n\t\t\t\t<string>RunShellScriptAction</string>\n\
         \t\t\t\t<key>InputUUID</key>\n\t\t\t\t<string>{input}</string>\n\
         \t\t\t\t<key>OutputUUID</key>\n\t\t\t\t<string>{output}</string>\n\
         \t\t\t\t<key>UUID</key>\n\t\t\t\t<string>{uuid}</string>\n\
         \t\t\t\t<key>UnlocalizedApplications</key>\n\t\t\t\t<array>\n\t\t\t\t\t<string>Automator</string>\n\t\t\t\t</array>\n\
         \t\t\t\t<key>isViewVisible</key>\n\t\t\t\t<integer>1</integer>\n\
         \t\t\t\t<key>location</key>\n\t\t\t\t<string>309.000000:253.000000</string>\n\
         \t\t\t</dict>\n\t\t\t<key>isViewVisible</key>\n\t\t\t<integer>1</integer>\n\t\t</dict>\n\t</array>\n\
         \t<key>connectors</key>\n\t<dict/>\n\
         \t<key>workflowMetaData</key>\n\t<dict>\n\
         \t\t<key>serviceApplicationBundleID</key>\n\t\t<string>com.apple.finder</string>\n\
         \t\t<key>serviceInputTypeIdentifier</key>\n\t\t<string>{service_input}</string>\n\
         \t\t<key>serviceOutputTypeIdentifier</key>\n\t\t<string>com.apple.Automator.nothing</string>\n\
         \t\t<key>serviceProcessesInput</key>\n\t\t<integer>0</integer>\n\
         \t\t<key>workflowTypeIdentifier</key>\n\t\t<string>com.apple.Automator.servicesMenu</string>\n\
         \t</dict>\n</dict>\n</plist>\n",
        command = xml_escape(&(action.command)(exe)),
        input = action.input_uuid,
        output = action.output_uuid,
        uuid = action.uuid,
        service_input = if action.send_types == "public.folder" {
            "com.apple.Automator.fileSystemObject.folder"
        } else {
            "com.apple.Automator.fileSystemObject"
        },
    )
}

fn launch_agent(exe: &str) -> String {
    format!(
        "{PLIST_HEAD}<plist version=\"1.0\">\n<dict>\n\
         \t<key>Label</key>\n\t<string>{LAUNCH_AGENT_LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{exe}</string>\n\t\t<string>serve</string>\n\t</array>\n\
         \t<key>ProcessType</key>\n\t<string>Background</string>\n\
         \t<key>RunAtLoad</key>\n\t<true/>\n\
         </dict>\n</plist>\n",
        exe = xml_escape(exe),
    )
}

fn home() -> Result<PathBuf, Error> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            Error::os(
                "find the home folder",
                "HOME is not set to an absolute path",
            )
        })
}

fn hooks(exe: &str, home: &Path) -> Vec<Hook> {
    let services = home.join("Library/Services");
    let mut hooks: Vec<Hook> = QUICK_ACTIONS
        .iter()
        .map(|action| {
            let bundle = services.join(format!("{}.workflow", action.name));
            Hook {
                name: format!("Quick Action: {}", action.name),
                root: bundle.clone(),
                parts: vec![
                    Part::file(
                        bundle.join("Contents/Info.plist"),
                        info_plist(action),
                        false,
                    ),
                    Part::file(
                        bundle.join("Contents/document.wflow"),
                        workflow_document(action, exe),
                        false,
                    ),
                ],
            }
        })
        .collect();
    let agent = home.join(format!("Library/LaunchAgents/{LAUNCH_AGENT_LABEL}.plist"));
    hooks.push(Hook {
        name: "Autostart (LaunchAgent)".to_owned(),
        root: agent.clone(),
        parts: vec![Part::file(agent, launch_agent(exe), false)],
    });
    hooks
}

pub(crate) fn install(exe: &Path) -> Result<(), Error> {
    let exe = exe_text(exe)?;
    hooks(&exe, &home()?).iter().try_for_each(files::install)
}

pub(crate) fn uninstall() -> Result<(), Error> {
    let home = home()?;
    let anchors = [home.clone(), home.join("Library")];
    hooks(PLACEHOLDER_EXE, &home)
        .iter()
        .try_for_each(|hook| files::remove(hook, &anchors))
}

pub(crate) fn status(exe: &Path) -> Vec<HookStatus> {
    match (exe_text(exe), home()) {
        (Ok(exe), Ok(home)) => hooks(&exe, &home).iter().map(files::status).collect(),
        (Err(error), _) | (_, Err(error)) => vec![HookStatus {
            name: "setup".to_owned(),
            installed: false,
            detail: error.to_string(),
        }],
    }
}

pub(crate) fn clipboard_files() -> Result<(ClipboardOp, Vec<PathBuf>), Error> {
    let output = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", PASTEBOARD_SCRIPT])
        .output()
        .map_err(|error| Error::ToolFailed {
            tool: "osascript",
            detail: error.to_string(),
        })?;
    if !output.status.success() {
        return Err(Error::ToolFailed {
            tool: "osascript",
            detail: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    let paths = pasteboard_paths(&String::from_utf8_lossy(&output.stdout));
    if paths.is_empty() {
        Err(Error::NoFiles)
    } else {
        Ok((ClipboardOp::Copy, paths))
    }
}

fn pasteboard_paths(listing: &str) -> Vec<PathBuf> {
    listing
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| bytes_path(percent_decode(line)))
        .collect()
}
