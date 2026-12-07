//! Seeded fault-injection simulation, differential check and golden resume-journal check for xfer-core.
//!
//! `cargo run -q -p xfer-core --example xfer_sim -- [all|golden|sim|diff] [--seeds N] [--seed S] [--dir PATH]`

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use xfer_core::copy::{
    CHUNK, Hooks, LargeArgs, Mode, SMALL_MAX, copy_large_data, hash_file, place_part,
};
use xfer_core::engine::Engine;
use xfer_core::error::{CopyError, Side};
use xfer_core::identity::Identity;
use xfer_core::invariant;
use xfer_core::journal::{Counters, Delta, Journal, NewJob};
use xfer_core::model::{
    Decision, Item, ItemFilter, ItemId, ItemKind, ItemState, JobId, JobKind, JobOptions, JobState,
    ScannedItem, Settings, Verify,
};
use xfer_core::protocol::{JobSummary, ResolveTarget};
use xfer_core::scan::mtime_ns;
use xxhash_rust::xxh3::Xxh3;

type Res<T> = Result<T, String>;

const GOLDEN: &str = include_str!("../golden/resume_journal.json");
const WAIT_LIMIT: Duration = Duration::from_secs(60);
const NAMES: [&str; 10] = [
    "plain",
    "two words",
    "ünï cödé",
    "日本語",
    "naïve café",
    "emoji-😀",
    "dots.in.name",
    "UPPER",
    "x-y_z",
    "data-copy",
];
const EXTENSIONS: [&str; 5] = [".txt", ".bin", "", ".tar.gz", ".JPG"];

static FAULTS: AtomicU64 = AtomicU64::new(0);
static FAULTS_ON_RUNNING_JOBS: AtomicU64 = AtomicU64::new(0);
static PARTS_DAMAGED: AtomicU64 = AtomicU64::new(0);
static CONFLICTS_DECIDED: AtomicU64 = AtomicU64::new(0);

fn say(text: impl Display) {
    let _ = writeln!(io::stdout().lock(), "{text}");
}

fn warn(text: impl Display) {
    let _ = writeln!(io::stderr().lock(), "{text}");
}

fn ctx<E: Display>(what: impl Display) -> impl FnOnce(E) -> String {
    move |err| format!("{what}: {err}")
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }

    fn range(&mut self, low: u64, high: u64) -> u64 {
        low + self.below(high - low + 1)
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }

    fn fill(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let word = self.next().to_le_bytes();
            chunk.copy_from_slice(&word[..chunk.len()]);
        }
    }
}

fn time_at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000 + secs)
}

fn write_content(path: &Path, seed: u64, size: u64, mtime: SystemTime) -> Res<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(ctx(parent.display()))?;
    }
    let mut file = File::create(path).map_err(ctx(path.display()))?;
    let mut rng = Rng::new(seed);
    let mut buf = vec![0u8; 1 << 20];
    let mut left = size;
    while left > 0 {
        let n = usize::try_from(left).map_or(buf.len(), |l| l.min(buf.len()));
        rng.fill(&mut buf[..n]);
        file.write_all(&buf[..n]).map_err(ctx(path.display()))?;
        left -= n as u64;
    }
    file.set_modified(mtime).map_err(ctx(path.display()))
}

fn content_hash(seed: u64, size: u64) -> u128 {
    let mut rng = Rng::new(seed);
    let mut hasher = Xxh3::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut left = size;
    while left > 0 {
        let n = usize::try_from(left).map_or(buf.len(), |l| l.min(buf.len()));
        rng.fill(&mut buf[..n]);
        hasher.update(&buf[..n]);
        left -= n as u64;
    }
    hasher.digest128()
}

fn file_hash(path: &Path) -> Res<u128> {
    let mut file = File::open(path).map_err(ctx(path.display()))?;
    let mut hasher = Xxh3::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(ctx(path.display()))?;
        if n == 0 {
            return Ok(hasher.digest128());
        }
        hasher.update(&buf[..n]);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Dir,
    File { size: u64, hash: u128 },
}

type Nodes = BTreeMap<String, Node>;

struct Walked {
    nodes: Nodes,
    mtimes: BTreeMap<String, i64>,
    parts: Vec<String>,
}

fn is_part(name: &str) -> bool {
    name.starts_with('.') && name.contains(".xfer-")
}

fn walk(root: &Path) -> Res<Walked> {
    let mut walked = Walked {
        nodes: Nodes::new(),
        mtimes: BTreeMap::new(),
        parts: Vec::new(),
    };
    if root.exists() {
        walk_into(root, "", &mut walked)?;
    }
    Ok(walked)
}

fn walk_into(dir: &Path, prefix: &str, out: &mut Walked) -> Res<()> {
    for entry in fs::read_dir(dir).map_err(ctx(dir.display()))? {
        let entry = entry.map_err(ctx(dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry.file_type().map_err(ctx(&rel))?;
        if kind.is_dir() {
            out.nodes.insert(rel.clone(), Node::Dir);
            walk_into(&entry.path(), &rel, out)?;
        } else if is_part(&name) {
            out.parts.push(rel);
        } else if !kind.is_symlink() {
            let meta = entry.metadata().map_err(ctx(&rel))?;
            let hash = file_hash(&entry.path())?;
            out.mtimes.insert(rel.clone(), mtime_ns(&meta));
            out.nodes.insert(
                rel,
                Node::File {
                    size: meta.len(),
                    hash,
                },
            );
        } else {
            return Err(format!("{rel}: a link, which the simulation never creates"));
        }
    }
    Ok(())
}

fn diff_nodes(what: &str, expected: &Nodes, actual: &Nodes) -> Res<()> {
    let keys: BTreeSet<&String> = expected.keys().chain(actual.keys()).collect();
    let problems: Vec<String> = keys
        .into_iter()
        .filter(|key| expected.get(*key) != actual.get(*key))
        .take(5)
        .map(|key| {
            format!(
                "{key}: expected {:?}, found {:?}",
                expected.get(key),
                actual.get(key)
            )
        })
        .collect();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("{what} differs: {}", problems.join("; ")))
    }
}

struct FileSpec {
    rel: String,
    seed: u64,
    size: u64,
    mtime: u64,
}

struct Plan {
    dirs: Vec<String>,
    files: Vec<FileSpec>,
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

fn pick_size(rng: &mut Rng) -> u64 {
    match rng.below(100) {
        0..15 => 0,
        15..35 => rng.range(1, 64),
        35..85 => rng.range(1024, 200 * 1024),
        _ => rng.range(200 * 1024, 2 * 1024 * 1024),
    }
}

fn gen_plan(rng: &mut Rng, big: bool, tricky: bool) -> Plan {
    let mut dirs: Vec<String> = Vec::new();
    let mut parents = vec![String::new()];
    for i in 0..rng.range(2, 8) {
        let parent = rng.pick(&parents).clone();
        let rel = join(&parent, &format!("{}-d{i}", rng.pick(&NAMES)));
        dirs.push(rel.clone());
        parents.push(rel);
    }
    if tricky {
        let mut rel = String::new();
        for level in 0..8 {
            rel = join(&rel, &format!("deep{level}"));
            dirs.push(rel.clone());
        }
        parents.push(rel);
        dirs.push("empty folder".to_owned());
    }
    let mut files = Vec::new();
    let mut add = |rng: &mut Rng, name: String, size: u64| {
        let parent = rng.pick(&parents).clone();
        files.push(FileSpec {
            rel: join(&parent, &name),
            seed: rng.next(),
            size,
            mtime: 100_000 + rng.below(50_000),
        });
    };
    for i in 0..rng.range(5, 40) {
        let name = format!("{}-{i}{}", rng.pick(&NAMES), rng.pick(&EXTENSIONS));
        let size = pick_size(rng);
        add(rng, name, size);
    }
    if big {
        let size = 2 * CHUNK as u64 + 1 + rng.below(1 << 20);
        add(rng, "multi chunk.bin".to_owned(), size);
    }
    if tricky {
        for (name, size) in [
            ("empty.bin", 0),
            ("one byte", 1),
            ("small max", SMALL_MAX),
            ("small max plus one", SMALL_MAX + 1),
            ("chunk plus one", CHUNK as u64 + 1),
        ] {
            add(rng, name.to_owned(), size);
        }
    }
    Plan { dirs, files }
}

fn materialize(plan: &Plan, root: &Path) -> Res<()> {
    fs::create_dir_all(root).map_err(ctx(root.display()))?;
    for dir in &plan.dirs {
        fs::create_dir_all(root.join(dir)).map_err(ctx(dir))?;
    }
    for file in &plan.files {
        write_content(
            &root.join(&file.rel),
            file.seed,
            file.size,
            time_at(file.mtime),
        )?;
    }
    Ok(())
}

fn nodes_of_plan(plan: &Plan) -> Nodes {
    let mut nodes = Nodes::new();
    let mut dirs: BTreeSet<String> = plan.dirs.iter().cloned().collect();
    for file in &plan.files {
        let mut parent = Path::new(&file.rel).parent();
        while let Some(dir) = parent.filter(|d| !d.as_os_str().is_empty()) {
            dirs.insert(dir.to_string_lossy().replace('\\', "/"));
            parent = dir.parent();
        }
        nodes.insert(
            file.rel.clone(),
            Node::File {
                size: file.size,
                hash: content_hash(file.seed, file.size),
            },
        );
    }
    for dir in plan.dirs.iter().cloned().chain(dirs) {
        let mut rel = String::new();
        for part in dir.split('/') {
            rel = join(&rel, part);
            nodes.insert(rel.clone(), Node::Dir);
        }
    }
    nodes
}

struct Case {
    src: PathBuf,
    dst: PathBuf,
    data: PathBuf,
    orig: Nodes,
}

impl Case {
    fn new(root: &Path, seed: u64, plan: &Plan) -> Res<Case> {
        let base = root.join(format!("seed-{seed}"));
        let case = Case {
            src: base.join("src"),
            dst: base.join("dst"),
            data: base.join("data"),
            orig: Nodes::new(),
        };
        fs::create_dir_all(&case.dst).map_err(ctx(case.dst.display()))?;
        materialize(plan, &case.tree_src())?;
        let orig = walk(&case.tree_src())?.nodes;
        diff_nodes(
            "the generated source against its plan",
            &nodes_of_plan(plan),
            &orig,
        )?;
        Ok(Case { orig, ..case })
    }

    fn tree_src(&self) -> PathBuf {
        self.src.join("tree")
    }

    fn tree_dst(&self) -> PathBuf {
        self.dst.join("tree")
    }

    fn file_count(&self) -> u64 {
        self.orig
            .values()
            .filter(|n| matches!(n, Node::File { .. }))
            .count() as u64
    }

    fn total_bytes(&self) -> u64 {
        self.orig
            .values()
            .map(|n| match n {
                Node::File { size, .. } => *size,
                Node::Dir => 0,
            })
            .sum()
    }
}

struct Running(Engine);

impl Deref for Running {
    type Target = Engine;

    fn deref(&self) -> &Engine {
        &self.0
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

fn open_engine(data: &Path) -> Res<Running> {
    Engine::open(data).map(Running).map_err(ctx("open engine"))
}

fn settings(rate: Option<u64>, hash: bool) -> Settings {
    Settings {
        small_workers: 4,
        large_workers: 2,
        bandwidth_limit: rate,
        verify_copies: if hash { Verify::Hash } else { Verify::Size },
        notify_on_finish: false,
        skip_identical: true,
    }
}

fn summary(engine: &Engine, job: JobId) -> Res<JobSummary> {
    engine
        .list_jobs()
        .into_iter()
        .find(|j| j.id == job)
        .ok_or_else(|| format!("job {job} vanished"))
}

fn wait_for(
    engine: &Engine,
    job: JobId,
    what: &str,
    ready: impl Fn(&JobSummary) -> bool,
) -> Res<JobSummary> {
    let started = Instant::now();
    loop {
        let s = summary(engine, job)?;
        if ready(&s) {
            return Ok(s);
        }
        if started.elapsed() > WAIT_LIMIT {
            return Err(format!(
                "timed out waiting for {what}: job is {}, {}/{} files, {} conflicts",
                s.state.name(),
                s.files_done,
                s.files_total,
                s.conflicts
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn finish(engine: &Engine, job: JobId) -> Res<JobSummary> {
    let s = wait_for(engine, job, "the job to finish", |s| s.state.is_finished())?;
    if s.state == JobState::Done {
        return Ok(s);
    }
    let failed = engine
        .items(job, ItemFilter::Failed, 0, 3)
        .map(|(items, _)| {
            items
                .iter()
                .map(|i| format!("{}: {:?}", i.rel.display(), i.error))
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default();
    Err(format!("job ended {}: {failed}", s.state.name()))
}

fn check_done(case: &Case, s: &JobSummary) -> Res<()> {
    if s.files_done != case.file_count() || s.files_failed != 0 || s.conflicts != 0 {
        return Err(format!(
            "counters are {} done, {} failed, {} in conflict for {} files",
            s.files_done,
            s.files_failed,
            s.conflicts,
            case.file_count()
        ));
    }
    Ok(())
}

fn check_quiescent(case: &Case, kind: JobKind) -> Res<()> {
    let src = walk(&case.tree_src())?;
    let dst = walk(&case.tree_dst())?;
    for (rel, node) in &case.orig {
        if !matches!(node, Node::File { .. }) {
            continue;
        }
        let at_dst = dst.nodes.get(rel);
        if at_dst.is_some_and(|found| found != node) {
            return Err(format!(
                "{rel} sits at the destination with wrong bytes: {at_dst:?}"
            ));
        }
        if src.nodes.get(rel) != Some(node) && at_dst != Some(node) {
            return Err(format!("source bytes lost: {rel} is in neither tree"));
        }
    }
    if let Some(stray) = dst.nodes.keys().find(|rel| !case.orig.contains_key(*rel)) {
        return Err(format!("stray file at the destination: {stray}"));
    }
    if kind == JobKind::Copy {
        diff_nodes("the source after a copy", &case.orig, &src.nodes)?;
    }
    Ok(())
}

fn check_complete(case: &Case, kind: JobKind) -> Res<()> {
    let dst = walk(&case.tree_dst())?;
    diff_nodes("the destination", &case.orig, &dst.nodes)?;
    if !dst.parts.is_empty() {
        return Err(format!("part files left behind: {:?}", dst.parts));
    }
    let src = walk(&case.tree_src())?;
    match kind {
        JobKind::Copy => diff_nodes("the source", &case.orig, &src.nodes),
        JobKind::Move => match src
            .nodes
            .iter()
            .find(|(_, n)| matches!(n, Node::File { .. }))
        {
            Some((rel, _)) => Err(format!("a finished move left {rel} in the source")),
            None => Ok(()),
        },
    }
}

fn plain(seed: u64, rng: &mut Rng, root: &Path) -> Res<()> {
    let plan = gen_plan(rng, false, false);
    let case = Case::new(root, seed, &plan)?;
    let engine = open_engine(&case.data)?;
    engine
        .set_settings(settings(None, rng.chance(50)))
        .map_err(ctx("settings"))?;
    let job = engine
        .add_job(JobKind::Copy, &[case.tree_src()], &case.dst, None)
        .map_err(ctx("add job"))?;
    let done = finish(&engine, job)?;
    check_done(&case, &done)?;
    check_complete(&case, JobKind::Copy)?;
    drop(engine);
    let again = open_engine(&case.data)?;
    thread::sleep(Duration::from_millis(300));
    let s = summary(&again, job)?;
    if s.state != JobState::Done {
        return Err(format!("a finished job came back as {}", s.state.name()));
    }
    check_complete(&case, JobKind::Copy)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    Pause,
    Cancel,
    Crash,
}

fn perturb_parts(rng: &mut Rng, dir: &Path) -> Res<()> {
    for rel in walk(dir)?.parts {
        let path = dir.join(&rel);
        let len = fs::metadata(&path).map_err(ctx(&rel))?.len();
        let action = rng.below(4);
        if action > 0 {
            PARTS_DAMAGED.fetch_add(1, Ordering::Relaxed);
        }
        match action {
            0 => {}
            1 => OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|f| f.set_len(rng.below(len + 1)))
                .map_err(ctx(&rel))?,
            2 => {
                let mut junk = vec![0u8; rng.range(1, 4096) as usize];
                rng.fill(&mut junk);
                OpenOptions::new()
                    .append(true)
                    .open(&path)
                    .and_then(|mut f| f.write_all(&junk))
                    .map_err(ctx(&rel))?;
            }
            _ => fs::remove_file(&path).map_err(ctx(&rel))?,
        }
    }
    Ok(())
}

fn interrupt(
    seed: u64,
    rng: &mut Rng,
    root: &Path,
    kind: JobKind,
    fault: Fault,
    big: bool,
) -> Res<()> {
    let plan = gen_plan(rng, big, false);
    let case = Case::new(root, seed, &plan)?;
    let budget_ms: u64 = if big { 1200 } else { 500 };
    let rate = (case.total_bytes() * 1000 / budget_ms).max(50_000);
    let hash = rng.chance(50);
    let engine = open_engine(&case.data)?;
    engine
        .set_settings(settings(Some(rate), hash))
        .map_err(ctx("settings"))?;
    let job = engine
        .add_job(kind, &[case.tree_src()], &case.dst, None)
        .map_err(ctx("add job"))?;
    thread::sleep(Duration::from_millis(
        rng.range(budget_ms / 4, budget_ms * 7 / 10),
    ));
    FAULTS.fetch_add(1, Ordering::Relaxed);
    if summary(&engine, job)?.state == JobState::Running {
        FAULTS_ON_RUNNING_JOBS.fetch_add(1, Ordering::Relaxed);
    }
    let faulted = match fault {
        Fault::Pause => engine.pause(job).is_ok(),
        Fault::Cancel => {
            let cancelled = engine.cancel(job).is_ok();
            thread::sleep(Duration::from_millis(60));
            cancelled
        }
        Fault::Crash => false,
    };
    drop(engine);
    check_quiescent(&case, kind)?;
    if fault == Fault::Crash {
        perturb_parts(rng, &case.tree_dst())?;
    }
    let engine = open_engine(&case.data)?;
    engine
        .set_settings(settings(None, hash))
        .map_err(ctx("settings"))?;
    let s = summary(&engine, job)?;
    if fault == Fault::Cancel && faulted {
        if s.state != JobState::Cancelled {
            return Err(format!("a cancelled job came back as {}", s.state.name()));
        }
        let before = walk(&case.tree_dst())?.nodes;
        thread::sleep(Duration::from_millis(300));
        diff_nodes(
            "a cancelled job's destination",
            &before,
            &walk(&case.tree_dst())?.nodes,
        )?;
        return check_quiescent(&case, kind);
    }
    if fault == Fault::Pause && faulted {
        if s.state != JobState::Paused {
            return Err(format!("a paused job came back as {}", s.state.name()));
        }
        engine.resume(job).map_err(ctx("resume"))?;
    }
    let done = finish(&engine, job)?;
    check_done(&case, &done)?;
    check_complete(&case, kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pre {
    Identical,
    Older,
    Newer,
}

fn sibling(rel: &str) -> String {
    let path = Path::new(rel);
    let name = path.file_name().unwrap_or_default();
    let stem = Path::new(name)
        .file_stem()
        .unwrap_or(name)
        .to_string_lossy();
    let ext = Path::new(name)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let renamed = format!("{stem} (2){ext}");
    match path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => format!("{}/{renamed}", parent.to_string_lossy().replace('\\', "/")),
        None => renamed,
    }
}

fn collide(
    seed: u64,
    rng: &mut Rng,
    root: &Path,
    policy: Option<Decision>,
    resolve: Decision,
    big: bool,
) -> Res<()> {
    let plan = gen_plan(rng, big, false);
    let case = Case::new(root, seed, &plan)?;
    let mut cats: BTreeMap<String, Pre> = BTreeMap::new();
    for file in &plan.files {
        if !rng.chance(35) {
            continue;
        }
        let cat = *rng.pick(&[Pre::Identical, Pre::Older, Pre::Newer]);
        let path = case.tree_dst().join(&file.rel);
        match cat {
            Pre::Identical => {
                write_content(&path, file.seed, file.size, time_at(file.mtime))?;
            }
            Pre::Older | Pre::Newer => {
                let size = if file.size == 0 || rng.chance(30) {
                    rng.range(1, 200)
                } else {
                    file.size
                };
                let mtime = if cat == Pre::Older {
                    file.mtime - 1000
                } else {
                    file.mtime + 1000
                };
                write_content(&path, file.seed ^ 0xDEAD_BEEF, size, time_at(mtime))?;
            }
        }
        cats.insert(file.rel.clone(), cat);
    }
    for n in 0..rng.range(1, 3) {
        write_content(
            &case.tree_dst().join(format!("stray-{n}.txt")),
            rng.next(),
            rng.range(1, 500),
            time_at(1000),
        )?;
    }
    let pre = walk(&case.tree_dst())?.nodes;
    let conflicts = cats.values().filter(|c| **c != Pre::Identical).count() as u64;
    let engine = open_engine(&case.data)?;
    let options = JobOptions {
        verify: if rng.chance(50) {
            Verify::Hash
        } else {
            Verify::Size
        },
        on_conflict: policy,
        skip_identical: true,
    };
    let job = engine
        .add_job(JobKind::Copy, &[case.tree_src()], &case.dst, Some(options))
        .map_err(ctx("add job"))?;
    let decision = match policy {
        Some(chosen) => chosen,
        None => {
            if conflicts > 0 {
                wait_for(&engine, job, "every conflict to be found", |s| {
                    s.scan_done
                        && s.conflicts == conflicts
                        && s.files_done + s.conflicts == s.files_total
                })?;
                let waiting = walk(&case.tree_dst())?;
                for (rel, node) in &pre {
                    if waiting.nodes.get(rel) != Some(node) {
                        return Err(format!(
                            "{rel} changed before any decision: {:?}",
                            waiting.nodes.get(rel)
                        ));
                    }
                }
                let resolved = engine
                    .resolve(job, ResolveTarget::AllConflicts, resolve)
                    .map_err(ctx("resolve"))?;
                if resolved != conflicts {
                    return Err(format!("resolved {resolved} of {conflicts} conflicts"));
                }
                CONFLICTS_DECIDED.fetch_add(resolved, Ordering::Relaxed);
            }
            resolve
        }
    };
    let done = finish(&engine, job)?;
    check_done(&case, &done)?;
    let mut expected = pre;
    for (rel, node) in &case.orig {
        let Node::File { .. } = node else {
            expected.insert(rel.clone(), Node::Dir);
            continue;
        };
        match cats.get(rel).copied() {
            Some(Pre::Identical) => {}
            Some(cat) => match decision {
                Decision::Skip => {}
                Decision::Overwrite => {
                    expected.insert(rel.clone(), node.clone());
                }
                Decision::KeepBoth => {
                    expected.insert(sibling(rel), node.clone());
                }
                Decision::OverwriteIfNewer => {
                    if cat == Pre::Older {
                        expected.insert(rel.clone(), node.clone());
                    }
                }
            },
            None => {
                expected.insert(rel.clone(), node.clone());
            }
        }
    }
    let after = walk(&case.tree_dst())?;
    diff_nodes(
        "the destination after the decisions",
        &expected,
        &after.nodes,
    )?;
    if !after.parts.is_empty() {
        return Err(format!("part files left behind: {:?}", after.parts));
    }
    diff_nodes("the source", &case.orig, &walk(&case.tree_src())?.nodes)
}

struct Probe {
    stop_after_chunks: u64,
    chunks: AtomicU64,
    watermark: AtomicU64,
}

impl Probe {
    fn new(stop_after_chunks: u64) -> Probe {
        Probe {
            stop_after_chunks,
            chunks: AtomicU64::new(0),
            watermark: AtomicU64::new(0),
        }
    }
}

impl Hooks for Probe {
    fn should_stop(&self) -> bool {
        self.stop_after_chunks > 0 && self.chunks.load(Ordering::Relaxed) >= self.stop_after_chunks
    }

    fn progress(&self, _bytes: u64) {
        self.chunks.fetch_add(1, Ordering::Relaxed);
    }

    fn read_done(&self, _bytes: u64, _took: Duration) {}

    fn write_done(&self, _bytes: u64, _took: Duration) {}

    fn throttle(&self, _bytes: u64) {}

    fn checkpoint(&self, watermark: u64) {
        self.watermark.store(watermark, Ordering::Relaxed);
    }

    fn resumed(&self, _watermark: u64, _from: u64) {}
}

fn watermark(seed: u64, root: &Path) -> Res<()> {
    let outcomes = thread::scope(|scope| {
        let runs = [0u64, 1, 2, 3, 4].map(|variant| {
            scope.spawn(move || {
                let mut rng = Rng::new(seed * 8 + variant);
                watermark_variant(seed, &mut rng, root, variant)
            })
        });
        runs.map(|run| {
            run.join()
                .unwrap_or_else(|_| Err("a damage variant panicked".to_owned()))
        })
    });
    outcomes.into_iter().collect()
}

fn watermark_variant(seed: u64, rng: &mut Rng, root: &Path, variant: u64) -> Res<()> {
    let dir = root
        .join(format!("seed-{seed}"))
        .join(format!("v{variant}"));
    fs::create_dir_all(&dir).map_err(ctx(dir.display()))?;
    let size = 2 * CHUNK as u64 + 1 + rng.below(1 << 20);
    let src = dir.join("big.bin");
    write_content(&src, rng.next(), size, time_at(50_000))?;
    let meta = fs::metadata(&src).map_err(ctx("source"))?;
    let want_hash = variant == 4 || rng.chance(60);
    let oracle = file_hash(&src)?;
    let part = dir.join(".big.bin.xfer-7");
    let args = |resume: u64, hooks: &Probe| {
        copy_large_data(&LargeArgs {
            src: &src,
            part: &part,
            size,
            mtime_ns: mtime_ns(&meta),
            resume,
            want_hash,
            hooks,
        })
    };
    let first = Probe::new(1);
    match args(0, &first) {
        Err(CopyError::Stopped) => {}
        Err(other) => return Err(format!("the first pass ended with {other}")),
        Ok(_) => return Err("the first pass was not stopped".to_owned()),
    }
    let mark = first.watermark.load(Ordering::Relaxed);
    if mark != CHUNK as u64 {
        return Err(format!("the checkpoint is at {mark}, not one chunk"));
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&part)
        .map_err(ctx("part"))?;
    match variant {
        1 => {
            let mut junk = vec![0u8; (size - mark + rng.range(1, 70_000)) as usize];
            rng.fill(&mut junk);
            file.seek_write_end(&junk).map_err(ctx("garbage"))?;
        }
        2 => file.set_len(rng.below(mark)).map_err(ctx("truncate"))?,
        4 => file.flip_byte(rng.below(mark)).map_err(ctx("flip"))?,
        _ => {}
    }
    drop(file);
    if variant == 3 {
        fs::remove_file(&part).map_err(ctx("remove part"))?;
    }
    let data = args(mark, &Probe::new(0)).map_err(ctx("resumed pass"))?;
    let expected_from = if variant == 2 || variant == 3 {
        0
    } else {
        mark
    };
    if data.resumed_from != expected_from {
        return Err(format!(
            "variant {variant} resumed from {}, expected {expected_from}",
            data.resumed_from
        ));
    }
    if want_hash && data.hash != Some(oracle.to_le_bytes()) {
        return Err("the hash of a resumed copy is not the hash of the source".to_owned());
    }
    let on_disk = hash_file(&part, Side::Destination, &Probe::new(0)).map_err(ctx("hash part"))?;
    let intact = on_disk == oracle.to_le_bytes();
    if intact == (variant == 4) {
        return Err(format!(
            "variant {variant}: the part's hash says intact = {intact}"
        ));
    }
    if variant == 4 {
        return Ok(());
    }
    let placed = dir.join("big.copy");
    if !place_part(&part, &placed, Mode::CreateNew).map_err(ctx("place"))? {
        return Err("the destination name was taken".to_owned());
    }
    if file_hash(&placed)? != oracle || fs::metadata(&placed).map_err(ctx("placed"))?.len() != size
    {
        return Err("the resumed file differs from the source".to_owned());
    }
    let placed_meta = fs::metadata(&placed).map_err(ctx("placed"))?;
    if mtime_ns(&placed_meta) != mtime_ns(&meta) {
        return Err("the resumed file lost the source's modified time".to_owned());
    }
    Ok(())
}

trait PartEdits {
    fn seek_write_end(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn flip_byte(&mut self, at: u64) -> io::Result<()>;
}

impl PartEdits for File {
    fn seek_write_end(&mut self, bytes: &[u8]) -> io::Result<()> {
        io::Seek::seek(self, io::SeekFrom::End(0))?;
        self.write_all(bytes)
    }

    fn flip_byte(&mut self, at: u64) -> io::Result<()> {
        io::Seek::seek(self, io::SeekFrom::Start(at))?;
        let mut byte = [0u8; 1];
        self.read_exact(&mut byte)?;
        byte[0] ^= 0xFF;
        io::Seek::seek(self, io::SeekFrom::Start(at))?;
        self.write_all(&byte)
    }
}

fn differential(seed: u64, root: &Path, tricky: bool) -> Res<()> {
    let mut rng = Rng::new(seed);
    let plan = gen_plan(&mut rng, false, tricky);
    let case = Case::new(root, seed, &plan)?;
    let engine = open_engine(&case.data)?;
    engine
        .set_settings(settings(None, tricky))
        .map_err(ctx("settings"))?;
    let job = engine
        .add_job(JobKind::Copy, &[case.tree_src()], &case.dst, None)
        .map_err(ctx("add job"))?;
    finish(&engine, job)?;
    let src = walk(&case.tree_src())?;
    let dst = walk(&case.tree_dst())?;
    diff_nodes(
        "the copy against the independent walk",
        &src.nodes,
        &dst.nodes,
    )?;
    diff_nodes(
        "the copy against the plan",
        &nodes_of_plan(&plan),
        &dst.nodes,
    )?;
    for (rel, at) in &src.mtimes {
        let copied = dst.mtimes.get(rel).copied().unwrap_or(i64::MIN);
        if (copied - at).abs() > 2_000_000_000 {
            return Err(format!(
                "{rel}: modified time {copied} against the source's {at}"
            ));
        }
    }
    if !dst.parts.is_empty() {
        return Err(format!("part files left behind: {:?}", dst.parts));
    }
    Ok(())
}

fn scenario_name(seed: u64) -> &'static str {
    match seed % 10 {
        0 => "plain copy and idempotent reopen",
        1 => "pause, restart, resume (copy)",
        2 => "crash and resume with damaged part files (copy)",
        3 => "cancel (copy)",
        4 => "crash and resume (move)",
        5 => "prompt on conflicts, then decide",
        6 => "conflict policy decided up front",
        7 => "pause, restart, resume (move)",
        8 => "large-file watermark resume",
        _ => "prompt or policy on conflicts",
    }
}

fn is_big(seed: u64) -> bool {
    seed % 10 == 2 || (seed % 10 == 6 && seed >= 10)
}

fn run_seed(seed: u64, root: &Path) -> Res<()> {
    let mut rng = Rng::new(seed);
    let decisions = [
        Decision::Skip,
        Decision::Overwrite,
        Decision::KeepBoth,
        Decision::OverwriteIfNewer,
    ];
    let big = is_big(seed);
    match seed % 10 {
        0 => plain(seed, &mut rng, root),
        1 => interrupt(seed, &mut rng, root, JobKind::Copy, Fault::Pause, false),
        2 => interrupt(seed, &mut rng, root, JobKind::Copy, Fault::Crash, big),
        3 => interrupt(seed, &mut rng, root, JobKind::Copy, Fault::Cancel, false),
        4 => interrupt(seed, &mut rng, root, JobKind::Move, Fault::Crash, false),
        5 => {
            let resolve = *rng.pick(&decisions);
            collide(seed, &mut rng, root, None, resolve, false)
        }
        6 => {
            let policy = *rng.pick(&decisions);
            collide(seed, &mut rng, root, Some(policy), policy, big)
        }
        7 => interrupt(seed, &mut rng, root, JobKind::Move, Fault::Pause, false),
        8 => watermark(seed, root),
        _ => {
            let resolve = *rng.pick(&decisions);
            let policy = rng.chance(50).then_some(resolve);
            collide(seed, &mut rng, root, policy, resolve, false)
        }
    }
}

fn run_seeds(seeds: &[u64], root: &Path) -> Vec<(u64, Res<()>)> {
    let next = AtomicU64::new(0);
    let results = Mutex::new(Vec::new());
    let threads = thread::available_parallelism()
        .map_or(4, usize::from)
        .min(8)
        .min(seeds.len().max(1));
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed) as usize;
                    let Some(seed) = seeds.get(at).copied() else {
                        return;
                    };
                    let outcome = run_seed(seed, root);
                    xfer_core::paths::lock(&results).push((seed, outcome));
                }
            });
        }
    });
    let mut all = results.into_inner().unwrap_or_else(|e| e.into_inner());
    all.sort_by_key(|(seed, _)| *seed);
    all
}

fn field<'a>(value: &'a Value, key: &str) -> Res<&'a Value> {
    value
        .get(key)
        .ok_or_else(|| format!("the fixture lacks {key}"))
}

fn as_u64(value: &Value, key: &str) -> Res<u64> {
    field(value, key)?
        .as_u64()
        .ok_or_else(|| format!("{key} is not an unsigned number"))
}

fn as_str<'a>(value: &'a Value, key: &str) -> Res<&'a str> {
    field(value, key)?
        .as_str()
        .ok_or_else(|| format!("{key} is not text"))
}

fn typed<T: serde::de::DeserializeOwned + serde::Serialize>(
    value: &Value,
    expect_back: &Value,
    what: &str,
) -> Res<T> {
    let decoded: T = serde_json::from_value(value.clone()).map_err(ctx(what))?;
    let back = serde_json::to_value(&decoded).map_err(ctx(what))?;
    if &back != expect_back {
        return Err(format!(
            "{what} drifted: fixture {expect_back}, re-encoded {back}"
        ));
    }
    Ok(decoded)
}

fn hash_hex(hash: Option<[u8; 16]>) -> Value {
    hash.map_or(Value::Null, |h| {
        Value::String(h.iter().map(|b| format!("{b:02x}")).collect())
    })
}

fn hash_from_hex(value: &Value) -> Res<Option<[u8; 16]>> {
    let Some(text) = value.as_str() else {
        return Ok(None);
    };
    let mut out = [0u8; 16];
    if text.len() != 32 {
        return Err(format!("hash {text} is not 32 hex digits"));
    }
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(ctx("hash"))?;
    }
    Ok(Some(out))
}

fn item_value(item: &Item) -> Value {
    let Item {
        id: _,
        job: _,
        root_idx,
        rel,
        kind,
        size,
        mtime_ns,
        state,
        bytes_done,
        dest_rel,
        decision,
        attempts,
        error,
        hash,
    } = item;
    json!({
        "rootIdx": root_idx,
        "rel": rel.to_string_lossy(),
        "kind": kind.as_str(),
        "size": size,
        "mtimeNs": mtime_ns,
        "state": state.as_str(),
        "bytesDone": bytes_done,
        "destRel": dest_rel.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "decision": decision.map(Decision::as_str),
        "attempts": attempts,
        "error": error,
        "hash": hash_hex(*hash),
    })
}

fn counters_value(c: &Counters) -> Value {
    let Counters {
        files_total,
        bytes_total,
        files_done,
        bytes_done,
        files_failed,
        conflicts,
    } = c;
    json!({
        "filesTotal": files_total,
        "bytesTotal": bytes_total,
        "filesDone": files_done,
        "bytesDone": bytes_done,
        "filesFailed": files_failed,
        "conflicts": conflicts,
    })
}

struct Seen {
    states: BTreeSet<&'static str>,
    waits: BTreeSet<String>,
    items: BTreeSet<&'static str>,
    decisions: BTreeSet<&'static str>,
}

fn golden_job(journal: &Journal, spec: &Value, seen: &mut Seen) -> Res<usize> {
    let kind: JobKind = typed(field(spec, "kind")?, field(spec, "kind")?, "job kind")?;
    let identity: Identity = typed(
        field(spec, "identity")?,
        field(spec, "identity")?,
        "identity",
    )?;
    let state: JobState = typed(field(spec, "state")?, field(spec, "state")?, "job state")?;
    let rewritten = spec
        .get("optionsRewritten")
        .unwrap_or(field(spec, "options")?);
    let options: JobOptions = typed(field(spec, "options")?, rewritten, "job options")?;
    seen.states.insert(state.name());
    if let JobState::Waiting { reason, .. } = state {
        seen.waits.insert(format!("{reason:?}"));
    }
    let roots: Vec<PathBuf> = field(spec, "roots")?
        .as_array()
        .ok_or("roots is not a list")?
        .iter()
        .filter_map(|r| r.as_str().map(PathBuf::from))
        .collect();
    let dest = PathBuf::from(as_str(spec, "dest")?);
    let created_at = as_u64(spec, "createdAt")? as i64;
    let job = journal
        .add_job(NewJob {
            kind,
            dest: dest.clone(),
            identity: identity.clone(),
            state,
            options,
            created_at,
            roots: roots.clone(),
        })
        .map_err(ctx("add job"))?;
    if field(spec, "scanDone")?.as_bool() == Some(true) {
        journal.set_scan_done(job);
    }
    let finished_at = field(spec, "finishedAt")?.as_i64();
    if finished_at.is_some() {
        journal.set_job_state(job, state, finished_at);
    }
    let fixture_items = field(spec, "items")?
        .as_array()
        .ok_or("items is not a list")?;
    let mut scanned = Vec::new();
    for row in fixture_items {
        scanned.push(ScannedItem {
            root_idx: as_u64(row, "rootIdx")? as u32,
            rel: PathBuf::from(as_str(row, "rel")?),
            kind: ItemKind::parse(as_str(row, "kind")?).ok_or("unknown item kind")?,
            size: as_u64(row, "size")?,
            mtime_ns: field(row, "mtimeNs")?.as_i64().ok_or("mtimeNs")?,
            failure: None,
        });
    }
    let inserted = journal
        .insert_items(job, scanned)
        .map_err(ctx("insert items"))?;
    if inserted.len() != fixture_items.len() {
        return Err(format!(
            "{} of {} items were inserted",
            inserted.len(),
            fixture_items.len()
        ));
    }
    let mut ids = Vec::new();
    for ((id, _), row) in inserted.iter().zip(fixture_items) {
        let state_text = as_str(row, "state")?;
        let item_state = ItemState::parse(state_text)
            .ok_or_else(|| format!("unknown item state {state_text}"))?;
        seen.items.insert(item_state.as_str());
        let decision = match field(row, "decision")?.as_str() {
            Some(text) => {
                Some(Decision::parse(text).ok_or_else(|| format!("unknown decision {text}"))?)
            }
            None => None,
        };
        if let Some(d) = decision {
            seen.decisions.insert(d.as_str());
        }
        let item = Item {
            id: *id,
            job,
            root_idx: as_u64(row, "rootIdx")? as u32,
            rel: PathBuf::from(as_str(row, "rel")?),
            kind: ItemKind::parse(as_str(row, "kind")?).ok_or("unknown item kind")?,
            size: as_u64(row, "size")?,
            mtime_ns: field(row, "mtimeNs")?.as_i64().ok_or("mtimeNs")?,
            state: item_state,
            bytes_done: as_u64(row, "bytesDone")?,
            dest_rel: field(row, "destRel")?.as_str().map(PathBuf::from),
            decision,
            attempts: as_u64(row, "attempts")? as u32,
            error: field(row, "error")?.as_str().map(str::to_owned),
            hash: hash_from_hex(field(row, "hash")?)?,
        };
        journal.write_item(&item, Delta::default());
        ids.push(*id);
    }
    journal.flush();
    let counters = journal.recount(job).map_err(ctx("recount"))?;
    let expect = field(spec, "expect")?;
    if counters_value(&counters) != *field(expect, "counters")? {
        return Err(format!(
            "counters are {}, the fixture says {}",
            counters_value(&counters),
            field(expect, "counters")?
        ));
    }
    journal.set_counters(job, counters);
    let rows = journal.load_jobs().map_err(ctx("load jobs"))?;
    let row = rows
        .iter()
        .find(|r| r.id == job)
        .ok_or("the journal lost the job")?;
    let same = row.kind == kind
        && row.dest == dest
        && row.identity == identity
        && row.state == state
        && row.options == options
        && row.created_at == created_at
        && row.finished_at == finished_at
        && row.scan_done == (field(spec, "scanDone")?.as_bool() == Some(true))
        && row.roots == roots
        && row.counters == counters;
    if !same {
        return Err(format!("the job came back different: {row:?}"));
    }
    for (id, fixture) in ids.iter().zip(fixture_items) {
        let item = journal
            .item(*id)
            .map_err(ctx("read item"))?
            .ok_or("the journal lost an item")?;
        if item.job != job {
            return Err("an item moved to another job".to_owned());
        }
        if &item_value(&item) != fixture {
            return Err(format!(
                "an item drifted: fixture {fixture}, journal {}",
                item_value(&item)
            ));
        }
    }
    let queue: Vec<String> = journal
        .next_items(job, ItemId(0), 100)
        .map_err(ctx("next items"))?
        .iter()
        .map(|i| i.rel.to_string_lossy().into_owned())
        .collect();
    let expected_queue: Vec<String> = field(expect, "resume")?
        .as_array()
        .ok_or("resume is not a list")?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    if queue != expected_queue {
        return Err(format!(
            "the resume queue is {queue:?}, the fixture says {expected_queue:?}"
        ));
    }
    Ok(fixture_items.len())
}

fn golden(root: &Path) -> Res<String> {
    let doc: Value = serde_json::from_str(GOLDEN).map_err(ctx("golden fixture"))?;
    if as_u64(&doc, "version")? != 1 {
        return Err("the golden fixture has an unknown version".to_owned());
    }
    let dir = root.join("golden");
    fs::create_dir_all(&dir).map_err(ctx(dir.display()))?;
    let journal = Journal::open(&dir.join("journal.db")).map_err(ctx("open journal"))?;
    let mut seen = Seen {
        states: BTreeSet::new(),
        waits: BTreeSet::new(),
        items: BTreeSet::new(),
        decisions: BTreeSet::new(),
    };
    let jobs = field(&doc, "jobs")?
        .as_array()
        .ok_or("jobs is not a list")?;
    let mut items = 0;
    for (n, spec) in jobs.iter().enumerate() {
        items +=
            golden_job(&journal, spec, &mut seen).map_err(|e| format!("golden job {n}: {e}"))?;
    }
    journal.close();
    let missing_items: Vec<_> = ItemState::ALL
        .iter()
        .filter(|s| !seen.items.contains(s.as_str()))
        .collect();
    if !missing_items.is_empty()
        || seen.states.len() != 7
        || seen.waits.len() != 4
        || seen.decisions.len() != 4
    {
        return Err(format!(
            "the fixture no longer covers every state: items missing {missing_items:?}, {} job states, {} waits, {} decisions",
            seen.states.len(),
            seen.waits.len(),
            seen.decisions.len()
        ));
    }
    Ok(format!("{} jobs, {items} items", jobs.len()))
}

struct Args {
    mode: String,
    seeds: u64,
    seed: Option<u64>,
    dir: Option<PathBuf>,
}

fn parse_args() -> Res<Args> {
    let mut args = Args {
        mode: "all".to_owned(),
        seeds: 25,
        seed: None,
        dir: None,
    };
    let mut input = std::env::args().skip(1);
    while let Some(arg) = input.next() {
        let mut value = |name: &str| input.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--seeds" => args.seeds = value("--seeds")?.parse().map_err(ctx("--seeds"))?,
            "--seed" => args.seed = Some(value("--seed")?.parse().map_err(ctx("--seed"))?),
            "--dir" => args.dir = Some(PathBuf::from(value("--dir")?)),
            "all" | "golden" | "sim" | "diff" => args.mode = arg,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(args)
}

fn invariant_selftest() -> Res<()> {
    let before = invariant::violations();
    if !xfer_core::check_invariant!(true, "sim.holds") || invariant::violations() != before {
        return Err("a holding invariant was reported".to_owned());
    }
    if xfer_core::check_invariant!(false, "sim.selftest", "seed {}", 0)
        || invariant::violations() != before + 1
    {
        return Err("a broken invariant was not reported".to_owned());
    }
    if !invariant::violation_at(before)
        .is_some_and(|line| line.starts_with("INVARIANT_VIOLATION {"))
    {
        return Err("the violation line is not structured".to_owned());
    }
    Ok(())
}

fn phase(name: &str, outcome: Res<String>, started: Instant, failed: &mut bool) {
    match outcome {
        Ok(detail) => say(format!(
            "ok    {name}: {detail} ({:.1}s)",
            started.elapsed().as_secs_f64()
        )),
        Err(err) => {
            *failed = true;
            say(format!("FAIL  {name}: {err}"));
        }
    }
}

fn simulate(root: &Path, seeds: &[u64], failed: &mut bool) -> Vec<u64> {
    let started = Instant::now();
    let results = run_seeds(seeds, root);
    let mut passed = Vec::new();
    for (seed, outcome) in &results {
        match outcome {
            Ok(()) => passed.push(*seed),
            Err(err) => {
                *failed = true;
                say(format!(
                    "FAIL  seed {seed} ({}): {err}",
                    scenario_name(*seed)
                ));
                say(format!(
                    "      reproduce: cargo run -q -p xfer-core --example xfer_sim -- sim --seed {seed}"
                ));
            }
        }
    }
    say(format!(
        "{}  simulation: {} of {} seeds passed ({:.1}s)",
        if passed.len() == results.len() {
            "ok  "
        } else {
            "FAIL"
        },
        passed.len(),
        results.len(),
        started.elapsed().as_secs_f64()
    ));
    say(format!(
        "      injected {} faults ({} while the job was running), damaged {} part files, decided {} conflicts",
        FAULTS.load(Ordering::Relaxed),
        FAULTS_ON_RUNNING_JOBS.load(Ordering::Relaxed),
        PARTS_DAMAGED.load(Ordering::Relaxed),
        CONFLICTS_DECIDED.load(Ordering::Relaxed)
    ));
    if results.len() >= 10 && FAULTS_ON_RUNNING_JOBS.load(Ordering::Relaxed) == 0 {
        *failed = true;
        say("FAIL  every fault landed on a job that was not running, so no resume was exercised");
    }
    passed
}

fn run(args: &Args, root: &Path) -> Res<bool> {
    let mut failed = false;
    let baseline = {
        invariant_selftest()?;
        invariant::violations()
    };
    let wants = |mode: &str| args.mode == "all" || args.mode == mode;
    if wants("golden") {
        let started = Instant::now();
        phase("golden journal", golden(root), started, &mut failed);
    }
    if wants("diff") {
        let started = Instant::now();
        let outcome = (0..3u64)
            .try_for_each(|n| differential(90_000 + n, root, n == 0))
            .map(|()| {
                "3 trees against an independent walk and the generator's own plan".to_owned()
            });
        phase("differential", outcome, started, &mut failed);
    }
    let mut passed = Vec::new();
    if wants("sim") {
        let seeds: Vec<u64> = match args.seed {
            Some(seed) => vec![seed],
            None => (0..args.seeds).collect(),
        };
        passed = simulate(root, &seeds, &mut failed);
    }
    if invariant::violations() != baseline {
        failed = true;
        say(format!(
            "FAIL  runtime invariants: {} broken, first {}",
            invariant::violations() - baseline,
            invariant::violation_at(baseline)
                .as_deref()
                .unwrap_or("(none)")
        ));
    }
    if !failed {
        for seed in passed {
            let _ = fs::remove_dir_all(root.join(format!("seed-{seed}")));
        }
    }
    Ok(failed)
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            warn(format!("xfer_sim: {err}"));
            return ExitCode::from(2);
        }
    };
    let owned = args.dir.is_none();
    let root = args
        .dir
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join(format!("xfer-sim-{}", std::process::id())));
    if let Err(err) = fs::create_dir_all(&root) {
        warn(format!("xfer_sim: {}: {err}", root.display()));
        return ExitCode::from(2);
    }
    xfer_core::log::init(&root.join("sim.log"));
    let started = Instant::now();
    let failed = match run(&args, &root) {
        Ok(failed) => failed,
        Err(err) => {
            say(format!("FAIL  {err}"));
            true
        }
    };
    say(format!("total {:.1}s", started.elapsed().as_secs_f64()));
    if failed {
        say(format!("kept {} for inspection", root.display()));
        ExitCode::FAILURE
    } else {
        if owned {
            let _ = fs::remove_dir_all(&root);
        }
        ExitCode::SUCCESS
    }
}
