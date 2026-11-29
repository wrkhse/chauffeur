import { copyFileSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { deepStrictEqual } from "node:assert/strict";
import { connectDaemonClient } from "@sourcefed/daemon";

const EVENT_TIMEOUT_MS = timeoutFromEnv("DEMO_A1_EVENT_TIMEOUT_MS", 30_000);
const ACK_TIMEOUT_MS = timeoutFromEnv("DEMO_A1_ACK_TIMEOUT_MS", 10_000);
const ACK_LOG_TIMEOUT_MS = 10_000;
const CLOSE_TIMEOUT_MS = 10_000;
const POLL_MS = 100;

const HOME = requireEnv("DEMO_A1_HOME");
const tackSocket = requireEnv("DEMO_A1_TACK_SOCKET");
const stateDir = requireEnv("DEMO_A1_SF_STATE");
const coreBin = requireEnv("DEMO_A1_CORE_WRAPPER");
const resultFile = requireEnv("DEMO_A1_RESULT");
const sourcefedDir = requireEnv("DEMO_A1_SOURCEFED_DIR");
const stderrLog = requireEnv("DEMO_A1_STDERR_LOG");

const target = { kind: "program", id: "demo-a1" };
const EXPECTED_ANNOTATIONS = {
  chauffeurTriaged: "true",
  chauffeurOutcome: "skip",
};

// Sourcefed's own integration harness is the sink under test: its daemon
// startup and stopProcess teardown are the ones sourcefed CI relies on, so a
// hand-rolled fake would prove nothing about the delivery path.
const harnessSource = path.join(
  sourcefedDir,
  "scripts",
  "integration",
  "harness.mjs",
);
copyFileSync(harnessSource, "harness.mjs");
const { assert, assertEqual, sleep, startHostDaemon } =
  await import("./harness.mjs");

let daemon;
let client;
let subscription;
let delivered;
let annotations;
let annotationProven = false;
let ackRPCs = 0;

try {
  daemon = await startHostDaemon({
    HOME,
    SOURCEFED_CORE_FOLLOW_BIN: coreBin,
    SOURCEFED_TACK_SOCKET: tackSocket,
    SOURCEFED_CORE_FOLLOW_PLUGIN: "chauffeur-triage",
    SOURCEFED_STATE_DIR: stateDir,
  });

  client = await connectDaemonClient({
    name: "demo-a1-proof",
    url: daemon.url,
  });

  const created = await client.request("monitor.create", {
    target,
    name: "demo a1 joint proof",
    sourceType: "core-follow",
    job: "demo",
    every: "5",
  });
  assertEqual(created.ok, true, `monitor.create failed: ${created.error}`);

  const received = [];

  subscription = await client.subscribe(
    target,
    async (events) => {
      received.push(...events);
    },
    { acknowledge: false },
  );

  delivered = await pollUntil(
    () => received[0],
    EVENT_TIMEOUT_MS,
    `no event for ${target.id} within ${EVENT_TIMEOUT_MS}ms`,
  );

  assertEqual(delivered.event.kind, "timer.fired", "delivered event kind");
  assert(
    String(delivered.event.id).startsWith("timer:demo:"),
    `unexpected event id ${delivered.event.id}`,
  );

  const body = delivered.event.body;

  assert(
    typeof body === "string",
    `delivered event body must be a string with annotations, got ${typeof body}: ${String(body)}`,
  );

  let parsed;

  try {
    parsed = JSON.parse(body);
  } catch (error) {
    throw new Error(
      `delivered event body is not valid JSON: ${body} (${error.message})`,
    );
  }

  annotations = parsed;

  deepStrictEqual(
    annotations,
    EXPECTED_ANNOTATIONS,
    `delivered annotations were ${JSON.stringify(annotations)}`,
  );
  annotationProven = true;

  const queuedID = delivered.id;

  const acked = await client.request("monitor.ack", {
    target,
    eventIDs: [queuedID],
  });
  ackRPCs += 1;
  assertEqual(acked.ok, true, `monitor.ack failed: ${acked.error}`);

  await pollUntil(
    async () => {
      const listed = await client.request("monitor.events", { target });

      return !listed.events.some((entry) => entry.id === queuedID);
    },
    ACK_TIMEOUT_MS,
    `acked ${queuedID} still queued after ${ACK_TIMEOUT_MS}ms`,
  );

  const ackLogLine = `sourcefed-core: ack ${delivered.event.id}: 1 event(s) removed`;

  try {
    await pollUntil(
      () =>
        readFileSync(stderrLog, "utf8")
          .split("\n")
          .some((line) => line === ackLogLine),
      ACK_LOG_TIMEOUT_MS,
      `no exact ack log line in ${stderrLog} within ${ACK_LOG_TIMEOUT_MS}ms: ${ackLogLine}`,
    );
  } catch (error) {
    throw new Error(`${error.message}\n${await ackFailureDiagnostics()}`);
  }

  writeResult();
  console.log(`demo-a-proof: delivered and acked ${delivered.event.id}`);
} catch (error) {
  process.exitCode = 1;
  console.error(`demo-a-proof: ${error?.stack ?? String(error)}`);

  if (annotationProven) writeResult();
} finally {
  if (subscription) {
    await bounded(subscription.close(), "subscription.close").catch(
      cleanupWarning("subscription.close"),
    );
  }

  if (client) {
    await bounded(client.close(), "client.close").catch(
      cleanupWarning("client.close"),
    );
  }

  if (daemon) {
    await bounded(daemon.stop(), "daemon.stop").catch(
      cleanupWarning("daemon.stop"),
    );
  }
}

/**
 * Writes the exact result shape the shell proof checks, with a trailing
 * newline.
 */
function writeResult() {
  const result = {
    id: delivered.event.id,
    eventKind: delivered.event.kind,
    annotations,
    ackRPCs,
    stateDir: path.join(stateDir, "core-follow", target.id),
  };

  writeFileSync(resultFile, JSON.stringify(result) + "\n");
}

/** Diagnostics added only when the child ack line never appears. */
async function ackFailureDiagnostics() {
  const tail = readFileSync(stderrLog, "utf8")
    .split("\n")
    .slice(-20)
    .join("\n");

  let logs;

  try {
    const result = await client.request("monitor.logs", { target });

    logs = String(JSON.stringify(result)).slice(0, 2_000);
  } catch (error) {
    logs = `unavailable: ${error.message}`;
  }

  return `stderr tail (last 20 lines) from ${stderrLog}:\n${tail}\nmonitor.logs (capped at 2000 chars):\n${logs}`;
}

/** Polls `predicate` every 100ms until it holds or a named deadline expires. */
async function pollUntil(predicate, timeoutMs, message) {
  const deadline = Date.now() + timeoutMs;

  while (Date.now() < deadline) {
    const value = await predicate();

    if (value) return value;

    await sleep(POLL_MS);
  }

  throw new Error(message);
}

/** Races one cleanup call against a fixed timeout so teardown cannot hang. */
function bounded(promise, label) {
  let timer;

  return Promise.race([
    promise,
    new Promise((_, reject) => {
      timer = setTimeout(
        () => reject(new Error(`${label} timed out`)),
        CLOSE_TIMEOUT_MS,
      );
    }),
  ]).finally(() => clearTimeout(timer));
}

/** Cleanup failures are reported but never replace the proof's own verdict. */
function cleanupWarning(label) {
  return (error) =>
    console.error(`demo-a-proof: ${label} failed: ${error.message}`);
}

function requireEnv(name) {
  const value = process.env[name];

  if (!value) throw new Error(`${name} is required`);

  return value;
}

function timeoutFromEnv(name, fallback) {
  const raw = process.env[name];

  if (raw === undefined) return fallback;

  const value = Number(raw);

  if (!Number.isInteger(value) || value <= 0) {
    throw new Error(`${name} must be a positive integer, got ${raw}`);
  }

  return value;
}
