/**
 * Build (or copy) the AudioSync analysis engine into src-tauri/resources/engine.
 * The revision built is pinned in package.json's `audiosyncEngine.ref`, matching the AudioSyncMaster release.
 *
 * Usage:
 *   npm run fetch-engine                    # build from the sibling checkout
 *   AUDIOSYNC_REPO=/path/to/repo npm run fetch-engine
 *   AUDIOSYNC_ENGINE_DIR=/path/to/built npm run fetch-engine   # copy a prebuilt tree
 *   AUDIOSYNC_ALLOW_UNPINNED=1 npm run fetch-engine            # build whatever the
 *                                                              # checkout has (dev only)
 *
 * To move both apps to a newer engine, bump `audiosyncEngine.ref` to the new
 * AudioSyncMaster release tag in one commit, so the change is visible in
 * history rather than happening silently on the next CI run.
 */

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const root = process.cwd();
const destination = path.join(root, "src-tauri", "resources", "engine");

/** Stamped beside the built engine and read back by the app. Must match ENGINE_VERSION_FILE in audiosync.rs. */
const VERSION_FILE = "ENGINE_VERSION";

/** Fail with something the reader can act on. */
function fail(message, hint) {
  console.error(`\nfetch-engine: ${message}\n`);
  if (hint) console.error(`${hint}\n`);
  process.exit(1);
}

function readPin() {
  const pkg = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
  const pin = pkg.audiosyncEngine;
  if (!pin || typeof pin.ref !== "string" || !pin.ref) {
    fail(
      "package.json has no audiosyncEngine.ref.",
      'Add { "audiosyncEngine": { "repository": "AdkHex/AudioSyncMaster", "ref": "v2.15.0" } }.',
    );
  }
  return pin;
}

function resolveRepo() {
  const explicit = process.env.AUDIOSYNC_REPO;
  if (explicit) {
    if (!fs.existsSync(path.join(explicit, "python", "bridge.py"))) {
      fail(
        `AUDIOSYNC_REPO is set to "${explicit}", but that is not an AudioSyncMaster checkout.`,
        "Expected to find python/bridge.py inside it.",
      );
    }
    return explicit;
  }

  // A sibling checkout, at this level or above -- matches the walk in
  // audiosync.rs's dev fallback, so both find the same checkout.
  const tried = [];
  for (let dir = root; ; dir = path.dirname(dir)) {
    const candidate = path.join(path.dirname(dir), "AudioSyncMaster");
    tried.push(candidate);
    if (fs.existsSync(path.join(candidate, "python", "bridge.py"))) {
      return candidate;
    }
    if (path.dirname(dir) === dir) break;
  }

  fail(
    "Could not find the AudioSyncMaster checkout.",
    `Looked for a sibling directory at:\n${tried.map((t) => `    ${t}`).join("\n")}\n` +
      "Set AUDIOSYNC_REPO to its location, or AUDIOSYNC_ENGINE_DIR to a prebuilt engine tree.",
  );
}

/** Run git in the checkout; null when git is missing or the command fails. */
function git(repo, args) {
  const result = spawnSync("git", ["-C", repo, ...args], { stdio: "pipe", encoding: "utf8" });
  if (result.error || result.status !== 0) return null;
  return result.stdout.trim();
}

/**
 * Confirm the checkout is at the pinned revision with a clean engine tree.
 * Returns the version string to stamp on the build.
 */
function verifyCheckout(repo, pin) {
  const allowUnpinned = process.env.AUDIOSYNC_ALLOW_UNPINNED === "1";
  const head = git(repo, ["rev-parse", "HEAD"]);
  if (!head) {
    if (allowUnpinned) {
      console.warn("fetch-engine: not a git checkout; building it unverified.");
      return `unknown (unverified build from ${repo})`;
    }
    fail(
      `${repo} is not a git checkout, so it cannot be verified against the pinned ${pin.ref}.`,
      "Clone AudioSyncMaster with git, or set AUDIOSYNC_ALLOW_UNPINNED=1 to build it anyway.",
    );
  }

  const described = git(repo, ["describe", "--tags", "--always", "--dirty"]) ?? head.slice(0, 7);
  const pinned = git(repo, ["rev-parse", "--verify", "--quiet", `${pin.ref}^{commit}`]);
  // Only engine source files matter; untracked files (venv, __pycache__)
  // aren't source changes.
  const dirty = git(repo, [
    "status",
    "--porcelain",
    "--untracked-files=no",
    "--",
    "audiosync",
    "python",
  ]);

  const problems = [];
  if (!pinned) {
    problems.push(
      `The pinned ref ${pin.ref} is not known to that checkout. Run: git -C "${repo}" fetch --tags`,
    );
  } else if (pinned !== head) {
    problems.push(
      `The checkout is at ${described} (${head.slice(0, 7)}), not the pinned ${pin.ref} ` +
        `(${pinned.slice(0, 7)}). Run: git -C "${repo}" checkout ${pin.ref}`,
    );
  }
  if (dirty) {
    problems.push(
      "The engine sources have uncommitted changes:\n" +
        dirty
          .split("\n")
          .map((line) => `    ${line}`)
          .join("\n"),
    );
  }

  if (problems.length === 0) {
    return `AudioSyncMaster ${pin.ref} (${head.slice(0, 7)})`;
  }

  if (!allowUnpinned) {
    fail(
      `The AudioSyncMaster checkout at ${repo} does not match the pinned engine.`,
      problems.join("\n\n") +
        "\n\nThe app must ship the same engine the AudioSyncMaster release ships, or the two " +
        "report different delays for the same files. To build the checkout as it is anyway " +
        "(for local testing of an unreleased engine), set AUDIOSYNC_ALLOW_UNPINNED=1.",
    );
  }

  console.warn(`fetch-engine: building an UNPINNED engine (${described}); the pin is ${pin.ref}.`);
  for (const problem of problems) console.warn(`fetch-engine:   ${problem.split("\n")[0]}`);
  return `AudioSyncMaster ${described} (${head.slice(0, 7)}) -- UNPINNED, release is ${pin.ref}`;
}

/** Clear a previous build but keep the committed README, which is what holds
 *  the directory in git for checkouts that never build the engine. */
function emptyDestination() {
  fs.mkdirSync(destination, { recursive: true });
  for (const entry of fs.readdirSync(destination)) {
    if (entry === "README.md") continue;
    fs.rmSync(path.join(destination, entry), { recursive: true, force: true });
  }
}

/** verbatimSymlinks keeps PyInstaller's relative links relative. Without it
 *  Node rewrites them to absolute paths into the build folder, so on macOS
 *  `_internal/Python` pointed at a build that was later removed and the engine
 *  could not load its own interpreter. */
function copyTree(from, to) {
  fs.cpSync(from, to, { recursive: true, verbatimSymlinks: true });
}

function writeVersion(version) {
  fs.writeFileSync(path.join(destination, VERSION_FILE), `${version}\n`);
}

const exeName = process.platform === "win32" ? "audiosync-cli.exe" : "audiosync-cli";

/** Confirm the result is actually runnable before declaring success. */
function verify() {
  const direct = path.join(destination, exeName);
  const nested = path.join(destination, "audiosync-cli", exeName);
  const found = [direct, nested].find((candidate) => fs.existsSync(candidate));
  if (!found) {
    fail(
      `The build finished but no ${exeName} was produced in ${destination}.`,
      "Check the PyInstaller output above for the real failure.",
    );
  }
  if (process.platform !== "win32") {
    // PyInstaller sets this itself, but a copied tree can lose the bit.
    fs.chmodSync(found, 0o755);
  }
  // A link out of the engine folder works now and breaks the day its target
  // is cleaned up, which the ping below cannot see.
  for (const entry of fs.readdirSync(destination, { recursive: true })) {
    const full = path.join(destination, String(entry));
    if (!fs.lstatSync(full).isSymbolicLink()) continue;
    const target = path.resolve(path.dirname(full), fs.readlinkSync(full));
    if (path.relative(destination, target).startsWith("..")) {
      fail(`${full} links outside the engine folder, to ${target}.`, "Copy the build with its links kept relative.");
    }
  }
  // Catches a missing dependency before a user hits Measure.
  const ping = spawnSync(found, [], { input: '{"command":"ping"}\n', encoding: "utf8" });
  if (ping.error || !String(ping.stdout).includes('"pong"')) {
    fail(
      `${found} started but did not answer a ping.`,
      (ping.error ? ping.error.message : String(ping.stderr).trim().split("\n").slice(-5).join("\n")) ||
        "No output. Check the PyInstaller hidden imports.",
    );
  }
  probeSubtitleTasks(found);
  const version = fs.readFileSync(path.join(destination, VERSION_FILE), "utf8").trim();
  console.log(`\nfetch-engine: engine ready at ${found}`);
  console.log(`fetch-engine: ${version}\n`);
}

/** The subtitle tasks the app sends (src-tauri/src/subsync.rs). */
const SUBTITLE_TASKS = ["sync"];

/** FFmpeg for the engine to run with: the one fetch-ffmpeg bundled, else
 *  whatever AUDIOSYNC_FFMPEG or PATH gives it. */
function ffmpegEnv() {
  const dir = path.join(root, "src-tauri", "resources", "ffmpeg");
  const tool = (name) => path.join(dir, process.platform === "win32" ? `${name}.exe` : name);
  const env = { ...process.env };
  if (!env.AUDIOSYNC_FFMPEG && fs.existsSync(tool("ffmpeg")) && fs.existsSync(tool("ffprobe"))) {
    env.AUDIOSYNC_FFMPEG = tool("ffmpeg");
    env.AUDIOSYNC_FFPROBE = tool("ffprobe");
  }
  return env;
}

/** Every subtitle task the app uses must load inside the frozen engine.
 *  A ping cannot tell: the tasks are imported by name only when a job asks
 *  for one, so a build missing them answers pings and fails every sync. A job
 *  with no inputs loads its task first and only then finds nothing to read,
 *  so any answer but "could not be loaded" means the task is there. */
function probeSubtitleTasks(engine) {
  const jobs = SUBTITLE_TASKS.map((task) => ({ task, id: `probe-${task}` }));
  const run = spawnSync(engine, [], {
    input: `${JSON.stringify({ command: "subsBatch", jobs })}\n{"command":"shutdown"}\n`,
    encoding: "utf8",
    env: ffmpegEnv(),
    timeout: 120000,
  });
  const events = String(run.stdout)
    .split("\n")
    .map((line) => {
      try {
        return JSON.parse(line);
      } catch {
        return null;
      }
    })
    .filter(Boolean);
  const done = events.filter((event) => event.type === "subsJobDone");
  if (done.length === 0) {
    const said = events.find((event) => event.type === "subsBatchDone")?.error ?? "";
    if (/FFmpeg was not found/i.test(said) && !process.env.CI) {
      console.warn("fetch-engine: subtitle tasks not checked: the engine found no FFmpeg (run fetch-ffmpeg first).");
      return;
    }
    fail(
      `${engine} did not run a subtitle job${said ? `: ${said}` : ""}.`,
      String(run.stderr).trim().split("\n").slice(-5).join("\n") || "No output.",
    );
  }
  const missing = done.filter((event) => /could not be loaded|No module named/.test(String(event.error ?? "")));
  if (missing.length > 0) {
    fail(
      `The built engine cannot load a subtitle task: ${missing.map((event) => event.error).join("; ")}`,
      "The subtitle engines are imported by name; check --collect-submodules audiosync.subs.",
    );
  }
  console.log(`fetch-engine: subtitle tasks load (${SUBTITLE_TASKS.join(", ")}).`);
}

const pin = readPin();

const prebuilt = process.env.AUDIOSYNC_ENGINE_DIR;
if (prebuilt) {
  if (!fs.existsSync(prebuilt)) {
    fail(`AUDIOSYNC_ENGINE_DIR is set to "${prebuilt}", which does not exist.`);
  }
  console.log(`fetch-engine: copying prebuilt engine from ${prebuilt}`);
  emptyDestination();
  copyTree(prebuilt, destination);
  // A tree built by this script carries its own stamp; one from anywhere else
  // is recorded as exactly that rather than claimed to be the pinned release.
  if (!fs.existsSync(path.join(destination, VERSION_FILE))) {
    writeVersion(`unknown (prebuilt copy from ${prebuilt}; pin is ${pin.ref})`);
  }
  verify();
  process.exit(0);
}

const repo = resolveRepo();

const entry = path.join(repo, "python", "bridge.py");
if (!fs.existsSync(entry)) {
  fail(
    `No python/bridge.py found in ${repo}.`,
    "That file is the engine's entry point; the checkout looks incomplete.",
  );
}

const version = verifyCheckout(repo, pin);

// Prefer the checkout's own virtualenv, which is where its pinned PyInstaller
// and the engine's dependencies live.
const venvPython =
  process.platform === "win32"
    ? path.join(repo, "python", ".venv", "Scripts", "python.exe")
    : path.join(repo, "python", ".venv", "bin", "python");
const python = fs.existsSync(venvPython)
  ? venvPython
  : process.platform === "win32"
    ? "python"
    : "python3";

console.log(`fetch-engine: building ${version} from ${repo}`);
console.log(`fetch-engine: using ${python}`);

const buildDir = path.join(repo, "build", "mkvbatchmux-pyi");
const distDir = path.join(repo, "build", "mkvbatchmux-engine");

// --onedir, not --onefile: a onefile build re-extracts to a temp directory on
// every launch, which is slow and trips antivirus. Hidden imports let the
// frozen build find its own package without relying on `python -m`'s cwd.
// The flags mirror AudioSyncMaster's own release build
// (.github/workflows/build-release.yml), so both apps ship the same engine;
// voiceworker.py is started as a script by the voice tools, so it travels as
// data rather than as an import.
//
// The subtitle engines are loaded by name when a job asks for one
// (audiosync/subs/tasks.py), which PyInstaller cannot follow, so the whole
// package is collected -- and the scripts its engine packs run with their own
// Python travel as data. Without them every subtitle sync in the installed app
// failed with "No module named 'audiosync.subs.sync'". The dub-sync planner and
// the aligner that lays a dub along the film (audiosync.align, which measuring
// a delay uses for any pair that is not one clean delay) are packages of parts
// collected the same way.
const subsWorkers = path.join(repo, "audiosync", "subs", "workers");
const result = spawnSync(
  python,
  [
    "-m",
    "PyInstaller",
    "--onedir",
    "--clean",
    "--noconfirm",
    "--log-level",
    "WARN",
    "--distpath",
    distDir,
    "--workpath",
    buildDir,
    "--specpath",
    buildDir,
    "--name",
    "audiosync-cli",
    "--paths",
    ".",
    ...[
      "audiosync",
      "audiosync.analyze",
      "audiosync.batch",
      "audiosync.correlate",
      "audiosync.matching",
      "audiosync.media",
      "audiosync.mux",
      "audiosync.dubsync",
      "audiosync.dubrender",
      "audiosync.voicefix",
      "audiosync.voicetools",
    ].flatMap((module) => ["--hidden-import", module]),
    "--add-data",
    `${path.join(repo, "audiosync", "voiceworker.py")}${path.delimiter}audiosync`,
    ...["audiosync.dubplan", "audiosync.align", "audiosync.subs"].flatMap((pkg) =>
      fs.existsSync(path.join(repo, ...pkg.split("."))) ? ["--collect-submodules", pkg] : [],
    ),
    ...(fs.existsSync(subsWorkers) ? ["--add-data", `${subsWorkers}${path.delimiter}audiosync/subs/workers`] : []),
    "--collect-all",
    "numpy",
    ...["scipy", "matplotlib", "tkinter", "PIL", "pandas", "pytest"].flatMap((module) => [
      "--exclude-module",
      module,
    ]),
    entry,
  ],
  // --collect-submodules looks the package up in a child Python before
  // --paths applies; without the checkout on its path it finds
  // "audiosync.subs is not a package" and collects nothing.
  {
    cwd: repo,
    stdio: "inherit",
    env: { ...process.env, PYTHONPATH: [repo, process.env.PYTHONPATH].filter(Boolean).join(path.delimiter) },
  },
);

if (result.error) {
  fail(
    `Could not run PyInstaller: ${result.error.message}`,
    `Install it first: ${python} -m pip install pyinstaller`,
  );
}
if (result.status !== 0) {
  fail(
    `PyInstaller exited with code ${result.status}.`,
    "The engine was not built; see the output above.",
  );
}

// --onedir puts everything under dist/<name>/.
const produced = path.join(distDir, "audiosync-cli");
if (!fs.existsSync(produced)) {
  fail(`PyInstaller reported success but ${produced} does not exist.`);
}

emptyDestination();
copyTree(produced, destination);
writeVersion(version);
verify();
