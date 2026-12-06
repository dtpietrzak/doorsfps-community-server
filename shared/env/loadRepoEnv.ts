/**
 * Load laptop env from env-vars/.env.development or env-vars/.env.prod.
 *
 * If those files are missing (EC2 checkout), fall back to ./ .env in cwd.
 * Existing process env is never overwritten.
 *
 * Import for side effect from process entrypoints. The module lives at
 * `server-community/shared/env/loadRepoEnv.ts`.
 */
import { readFileSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

export type LoadRepoEnvResult = {
  path: string | null;
  source: "env-vars" | "fallback" | "none";
};

function exists(path: string): boolean {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

function existsDir(path: string): boolean {
  try {
    return statSync(path).isDirectory();
  } catch {
    return false;
  }
}

function walkForRepoRoot(start: string): string | null {
  let dir = start;
  for (let i = 0; i < 10; i++) {
    if (existsDir(join(dir, "env-vars"))) return dir;
    const parent = dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return null;
}

export function findRepoRoot(): string | null {
  const starts: string[] = [process.cwd()];
  try {
    starts.push(fileURLToPath(new URL("../..", import.meta.url)));
  } catch {
    // compiled binary / odd URL
  }
  for (const start of starts) {
    const root = walkForRepoRoot(start);
    if (root) return root;
  }
  return null;
}

export function envFileName(doorsEnv = process.env.DOORS_ENV): string {
  const raw = (doorsEnv ?? "development").trim().toLowerCase();
  if (raw === "prod" || raw === "production") return ".env.prod";
  return ".env.development";
}

function parseDotenv(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  for (let i = 0; i < lines.length; i++) {
    const rawLine = lines[i];
    const trimmed = rawLine.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const match = /^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$/.exec(
      rawLine,
    );
    if (!match) continue;
    const key = match[1];
    let rest = match[2];
    let value: string;
    if (rest.startsWith("'") || rest.startsWith('"')) {
      const quote = rest[0];
      rest = rest.slice(1);
      let acc = "";
      let closed = false;
      while (true) {
        let j = 0;
        while (j < rest.length) {
          const ch = rest[j];
          if (quote === '"' && ch === "\\" && j + 1 < rest.length) {
            const next = rest[j + 1];
            if (next === "n") acc += "\n";
            else if (next === "r") acc += "\r";
            else if (next === "t") acc += "\t";
            else acc += next;
            j += 2;
            continue;
          }
          if (ch === quote) {
            closed = true;
            break;
          }
          acc += ch;
          j++;
        }
        if (closed || i + 1 >= lines.length) break;
        acc += "\n";
        i++;
        rest = lines[i];
      }
      value = acc;
    } else {
      const commentIdx = rest.search(/\s+#/);
      value = (commentIdx === -1 ? rest : rest.slice(0, commentIdx)).trim();
    }
    out[key] = value;
  }
  return out;
}

function applyParsed(text: string): void {
  const record = parseDotenv(text);
  for (const [key, value] of Object.entries(record)) {
    if (process.env[key] === undefined) {
      process.env[key] = value;
    }
  }
}

/** Apply one dotenv file. Does not override keys already set. */
export function applyEnvFile(path: string): boolean {
  if (!exists(path)) return false;
  applyParsed(readFileSync(path, "utf8"));
  return true;
}

/** Load the unified file (or cwd .env). Safe to call more than once. */
export function loadRepoEnv(
  fallback = join(process.cwd(), ".env"),
): LoadRepoEnvResult {
  const root = findRepoRoot();
  if (root) {
    const unified = join(root, "env-vars", envFileName());
    if (exists(unified)) {
      applyParsed(readFileSync(unified, "utf8"));
      return { path: unified, source: "env-vars" };
    }
  }
  if (exists(fallback)) {
    applyParsed(readFileSync(fallback, "utf8"));
    return { path: fallback, source: "fallback" };
  }
  return { path: null, source: "none" };
}

loadRepoEnv();
