'use strict';
// Records the conversation id of an Antigravity session that Orrerix launched
// (#3919). agy runs this script for the SessionStart and Stop events, and passes
// the event name as its one argument.
//
// The script writes only when Orrerix launched the session. Both identity
// variables must be set, the directory must be absolute, and the key must be one
// plain name, so the one write stays inside the directory Orrerix chose. Any other
// input is read and dropped. The script never writes anywhere else, and it always
// exits 0, so a failed record cannot stop the agent.
const fs = require('fs');
const path = require('path');

// One plain name: at most 64 characters, the same limit the reader applies
// (crates/loomux-engine/src/pathseg.rs, MAX_SEGMENT_LEN).
const PLAIN = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/;
// Windows opens these names as devices, with or without an extension.
const RESERVED = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])$/i;

/** The one file this session may write, or null when Orrerix did not launch it. */
function targetFor(env) {
  const dir = env.ORRERIX_AGY_HOOK_DIR;
  const key = env.ORRERIX_AGY_HOOK_KEY;
  if (!dir || !key) return null;
  if (!path.isAbsolute(dir) || !PLAIN.test(key) || RESERVED.test(key)) return null;
  const resolved = path.resolve(dir);
  const target = path.join(resolved, key + '.json');
  return path.dirname(target) === resolved ? target : null;
}

/** Write the record atomically: a temporary file, then a rename over the target. */
function record(event, body, target) {
  let input;
  try {
    input = JSON.parse(body);
  } catch {
    return;
  }
  if (!input || typeof input.conversationId !== 'string' || !PLAIN.test(input.conversationId)) return;
  try {
    const tmp = target + '.tmp';
    // Only the id and the event name go to disk. The payload also carries the
    // user's last prompt and file paths, and none of that belongs in this file.
    fs.writeFileSync(tmp, JSON.stringify({ conversationId: input.conversationId, event }));
    fs.renameSync(tmp, target);
  } catch {
    // Fail open: a record that cannot be written is simply not recorded.
  }
}

// The agent expects a JSON object on stdout. An empty object changes nothing
// (https://antigravity.google/docs/build-plugins/).
function answer() {
  process.stdout.write('{}');
}

function main() {
  const target = targetFor(process.env);
  const event = process.argv[2] === 'Stop' ? 'Stop' : 'SessionStart';
  const chunks = [];
  let answered = false;
  const done = () => {
    if (!answered) {
      answered = true;
      answer();
    }
  };
  process.stdin.on('data', (chunk) => chunks.push(chunk));
  process.stdin.on('end', () => {
    // Drain the payload even when Orrerix did not launch this session. Only a
    // target lets a write happen.
    if (target) record(event, Buffer.concat(chunks).toString('utf8'), target);
    done();
  });
  process.stdin.on('error', done);
}

main();
