// Stub for the red commit. The implementation follows.
export type HookRead = { state: "absent" } | { state: "waiting" } | { state: "found"; conversationId: string };
export function isPlainConversationId(_id: string): boolean {
  return false;
}
export function hookEnvPairs(_program: string, _dir: string, _key: string): [string, string][] | null {
  return null;
}
export function newHookKey(): string {
  return "";
}
export function learnStep(_state: { adopted: boolean; forkOf: string | null }, _observed: string | null): string | null {
  return null;
}
export async function pollAgyHook(_opts: {
  key: string;
  forkOf: string | null;
  read: (key: string) => Promise<HookRead>;
  onAdopt: (id: string) => void;
  onMissing: () => void;
  isLive: () => boolean;
  intervalMs: number;
  missingAfterMs: number;
  maxMs: number;
}): Promise<void> {}
