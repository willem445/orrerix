// Antigravity (`agy`) session identity, kept out of panerestore.ts because that
// file is grandfathered over its size ceiling (test/filebudget.test.ts).
//
// The vendor facts behind these helpers are cited in docs/design/antigravity.md.
// agy resumes a conversation with `agy --conversation <id>`. It has no
// `--session-id` and no `--resume`, so no shared flag set names its identity.

/** agy's conversation flag. Resume reads it. A fresh line carries no id, because
 *  agy cannot pre-assign a conversation id. */
export const AGY_CONVERSATION_FLAG = "--conversation";

/** The tokens with every `--conversation` flag removed, with its value. */
function withoutConversation(tokens: readonly string[]): string[] {
  const kept: string[] = [];
  for (let i = 0; i < tokens.length; i++) {
    if (tokens[i] === AGY_CONVERSATION_FLAG) {
      i++; // skip the flag's value
    } else if (!tokens[i].startsWith(`${AGY_CONVERSATION_FLAG}=`)) {
      kept.push(tokens[i]);
    }
  }
  return kept;
}

function commandTokens(command: string): string[] {
  return command.trim().split(/\s+/);
}

/** The conversation id a recorded agy line names, or null. The command is read
 *  first, then argv, the same order every other CLI's id reader uses. */
export function agyConversationId(command: string | null, argv: string[] | null): string | null {
  const scan = (tokens: readonly string[]): string | null => {
    for (let i = 0; i < tokens.length; i++) {
      const t = tokens[i];
      if (t === AGY_CONVERSATION_FLAG) {
        const value = tokens[i + 1];
        return value && !value.startsWith("-") ? value : null;
      }
      if (t.startsWith(`${AGY_CONVERSATION_FLAG}=`)) {
        return t.slice(AGY_CONVERSATION_FLAG.length + 1) || null;
      }
    }
    return null;
  };
  if (command && command.trim()) {
    const id = scan(commandTokens(command));
    if (id) return id;
  }
  if (argv && argv.length) return scan(argv);
  return null;
}

/** Resume a recorded agy line in its own conversation. A recorded
 *  `--conversation` is replaced, never doubled. */
export function agyResumeCommand(
  command: string | null,
  argv: string[] | null,
  sessionId: string
): { command?: string; argv?: string[] } {
  if (command && command.trim()) {
    return { command: [...withoutConversation(commandTokens(command)), AGY_CONVERSATION_FLAG, sessionId].join(" ") };
  }
  if (argv && argv.length) {
    return { argv: [...withoutConversation(argv), AGY_CONVERSATION_FLAG, sessionId] };
  }
  return { command: `agy ${AGY_CONVERSATION_FLAG} ${sessionId}` };
}

/** Start agy fresh in place. The recorded conversation is dropped, and no id
 *  flag is added. */
export function agyFreshCommand(command: string | null, argv: string[] | null): { command?: string; argv?: string[] } {
  if (command && command.trim()) return { command: withoutConversation(commandTokens(command)).join(" ") };
  if (argv && argv.length) return { argv: withoutConversation(argv) };
  return { command: "agy" };
}

/** A recorded agy line without its conversation, for a fork to build on. */
export function agyBareCommand(command: string): string {
  return withoutConversation(commandTokens(command)).join(" ");
}

/** The argv form of `agyBareCommand`. */
export function agyBareArgv(argv: string[]): string[] {
  return withoutConversation(argv);
}
