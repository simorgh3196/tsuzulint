import { spawn, type ChildProcess } from "node:child_process";

import { buildCliArgs } from "./protocol";

export type RunMode = "lint" | "fix";

export interface RunnerOptions {
  /** Executable name or absolute path to the `tzlint` binary. */
  binaryPath: string;
  /** Optional explicit config path passed through as `-c <path>`. */
  configPath?: string;
  /** Working directory used for config discovery (defaults to the process cwd). */
  cwd?: string;
  /** AbortSignal used to cancel an in-flight run (superseding runs, document close). */
  signal?: AbortSignal;
}

export interface RunResult {
  stdout: string;
  stderr: string;
  exitCode: number | null;
  signal: NodeJS.Signals | null;
}

/** Thrown when the configured `tzlint` executable cannot be found (ENOENT). */
export class BinaryNotFoundError extends Error {
  readonly binaryPath: string;

  constructor(binaryPath: string) {
    super(
      `Could not find the tzlint binary "${binaryPath}". Install tzlint or set "tzlint.binaryPath".`,
    );
    this.name = "BinaryNotFoundError";
    this.binaryPath = binaryPath;
  }
}

/** Thrown when `tzlint` exits with an unexpected status or an operational error. */
export class TzlintExitError extends Error {
  readonly exitCode: number | null;
  readonly stderr: string;

  constructor(mode: RunMode, exitCode: number | null, stderr: string) {
    const detail = stderr.trim() || `exit code ${exitCode ?? "unknown"}`;
    super(`tzlint ${mode} failed (exit code ${exitCode ?? "unknown"}): ${detail}`);
    this.name = "TzlintExitError";
    this.exitCode = exitCode;
    this.stderr = stderr;
  }
}

export function createAbortError(): Error {
  const error = new Error("The tzlint operation was aborted.");
  error.name = "AbortError";
  return error;
}

export function isAbortError(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError";
}

/**
 * Run `tzlint lint - --format json` or `tzlint fix -` with `input` on stdin.
 *
 * `lint` exits 1 when diagnostics are found, and `fix -` exits 0 even when it changed the
 * document; both are treated as success so the caller can consume stdout. Exit code 2 (and any
 * other unexpected status) becomes a {@link TzlintExitError} carrying stderr. An abort rejects
 * with an error whose `name` is `"AbortError"`.
 */
export function runTzlint(mode: RunMode, input: string, options: RunnerOptions): Promise<RunResult> {
  const args = buildCliArgs(mode, options.configPath);

  return new Promise<RunResult>((resolve, reject) => {
    if (options.signal?.aborted) {
      reject(createAbortError());
      return;
    }

    let child: ChildProcess;
    try {
      child = spawn(options.binaryPath, args, {
        cwd: options.cwd,
        stdio: ["pipe", "pipe", "pipe"],
        windowsHide: true,
      });
    } catch (error) {
      reject(error);
      return;
    }

    const stdoutChunks: Buffer[] = [];
    const stderrChunks: Buffer[] = [];
    let settled = false;
    let aborted = false;
    let killTimer: NodeJS.Timeout | undefined;

    const onAbort = (): void => {
      aborted = true;
      child.kill();
      // Escalate if the process ignores SIGTERM so a superseded run cannot hang forever.
      killTimer = setTimeout(() => {
        if (!settled) {
          child.kill("SIGKILL");
        }
      }, 2000);
      killTimer.unref();
    };

    const cleanup = (): void => {
      options.signal?.removeEventListener("abort", onAbort);
      if (killTimer !== undefined) {
        clearTimeout(killTimer);
        killTimer = undefined;
      }
    };

    const settle = (action: () => void): void => {
      if (settled) {
        return;
      }
      settled = true;
      cleanup();
      action();
    };

    options.signal?.addEventListener("abort", onAbort, { once: true });

    child.stdout?.on("data", (chunk: Buffer | string) => {
      stdoutChunks.push(typeof chunk === "string" ? Buffer.from(chunk) : chunk);
    });
    child.stderr?.on("data", (chunk: Buffer | string) => {
      stderrChunks.push(typeof chunk === "string" ? Buffer.from(chunk) : chunk);
    });

    // Ignore EPIPE: the child may exit before consuming all of stdin (for example, a bad config).
    child.stdin?.on("error", () => {
      // Handled via the process exit status instead.
    });
    child.stdin?.end(input, "utf8");

    child.on("error", (error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT") {
        settle(() => reject(new BinaryNotFoundError(options.binaryPath)));
        return;
      }
      settle(() => reject(error));
    });

    child.on("close", (code, signal) => {
      if (aborted || options.signal?.aborted) {
        settle(() => reject(createAbortError()));
        return;
      }

      const result: RunResult = {
        stdout: Buffer.concat(stdoutChunks).toString("utf8"),
        stderr: Buffer.concat(stderrChunks).toString("utf8"),
        exitCode: code,
        signal,
      };

      // `lint` exits 1 when it reports findings; that is a successful lint run with JSON on
      // stdout. `fix -` exits 0 on success (including when the document changed).
      const expectedStatus = mode === "lint" ? code === 0 || code === 1 : code === 0;
      if (expectedStatus) {
        settle(() => resolve(result));
        return;
      }

      settle(() => reject(new TzlintExitError(mode, code, result.stderr)));
    });
  });
}
