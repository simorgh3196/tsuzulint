import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import * as vscode from "vscode";
import {
  CloseAction,
  type CloseHandlerResult,
  DidSaveTextDocumentNotification,
  ErrorAction,
  type ErrorHandler,
  type ErrorHandlerResult,
  LanguageClient,
  type LanguageClientOptions,
  RevealOutputChannelOn,
  type ServerOptions,
  State,
} from "vscode-languageclient/node";

import {
  buildDocumentSelector,
  buildLspArgs,
  isBinaryNotFoundError,
  isSupportedDocument,
  missingBinaryMessage,
  normalizeBinaryPath,
} from "./lspConfig";

const SOURCE_FIX_ALL = vscode.CodeActionKind.SourceFixAll.append("tzlint");
const START_TIMEOUT_MS = 30_000;
const FORCE_KILL_DELAY_MS = 2_000;

interface ClientLifecycle {
  started: boolean;
  stopping: boolean;
}

interface ClientHandle {
  client: LanguageClient;
  process: ChildProcessWithoutNullStreams | undefined;
  lifecycle: ClientLifecycle;
}

interface ExtensionSettings {
  binaryPath: string;
  configPath: string;
}

function readSettings(scope?: vscode.ConfigurationScope): ExtensionSettings {
  const config = vscode.workspace.getConfiguration("tzlint", scope);
  return {
    binaryPath: normalizeBinaryPath(config.get<string>("binaryPath")),
    configPath: (config.get<string>("configPath") ?? "").trim(),
  };
}

function errorMessage(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }
  return typeof error === "string" ? error : String(error);
}

function isVscodeUri(value: unknown): value is vscode.Uri {
  return (
    typeof value === "object" &&
    value !== null &&
    "scheme" in value &&
    typeof value.scheme === "string" &&
    "fsPath" in value &&
    typeof value.fsPath === "string"
  );
}

class TzlintLanguageClient extends LanguageClient {
  override error(
    message: string,
    data?: unknown,
    showNotification?: boolean | "force",
  ): void {
    // A missing binary is reported once by the extension with Settings / Open Log actions;
    // suppress the client's duplicate forced error notification. It still logs the failure.
    if (isBinaryNotFoundError(data)) {
      this.outputChannel.appendLine(
        `[error] ${message}${data === undefined ? "" : `: ${errorMessage(data)}`}`,
      );
      return;
    }
    super.error(message, data, showNotification);
  }
}

class TzlintClientController implements vscode.Disposable {
  private readonly output: vscode.OutputChannel;
  private readonly registrations: vscode.Disposable[] = [];
  private readonly reportedMissingBinaries = new Set<string>();
  private readonly reportedErrors = new Set<string>();
  private handle: ClientHandle | undefined;
  private queue: Promise<void> = Promise.resolve();
  private disposed = false;
  private disposePromise: Promise<void> | undefined;

  constructor() {
    this.output = vscode.window.createOutputChannel("TsuzuLint");

    this.registrations.push(
      vscode.commands.registerCommand("tzlint.lint", (uri?: unknown) =>
        this.commandLint(uri),
      ),
      vscode.commands.registerCommand("tzlint.fix", (uri?: unknown) =>
        this.commandFix(uri),
      ),
      vscode.commands.registerCommand("tzlint.fixAll", (uri?: unknown) =>
        this.commandFixAll(uri),
      ),
      vscode.commands.registerCommand("tzlint.restartServer", () =>
        this.commandRestartServer(),
      ),
      vscode.workspace.onDidChangeConfiguration((event) =>
        this.handleConfigurationChange(event),
      ),
    );

    void this.enqueue(
      () => this.startClient(),
      "Starting TsuzuLint language server failed",
    );
  }

  dispose(): void {
    void this.disposeAsync();
  }

  disposeAsync(): Promise<void> {
    if (this.disposePromise !== undefined) {
      return this.disposePromise;
    }
    this.disposed = true;
    const handle = this.handle;
    if (handle !== undefined && handle.client.state === State.Starting) {
      handle.lifecycle.stopping = true;
      this.terminateChild(handle.process);
    }
    this.disposePromise = (async () => {
      await this.queue;
      await this.stopClient();
      for (const registration of this.registrations.splice(0)) {
        registration.dispose();
      }
      this.output.dispose();
    })();
    return this.disposePromise;
  }

  private enqueue(task: () => Promise<void>, failureContext: string): Promise<void> {
    const next = this.queue
      .then(task, task)
      .catch((error: unknown) => {
        this.output.appendLine(
          `[error] ${failureContext}: ${errorMessage(error)}`,
        );
      });
    this.queue = next;
    return next;
  }

  private scheduleRestart(reason: string): Promise<void> {
    return this.enqueue(async () => {
      if (this.disposed) {
        return;
      }
      this.output.appendLine(`[info] (Re)starting TsuzuLint language server (${reason}).`);
      await this.stopClient();
      await this.startClient();
    }, "Restarting TsuzuLint language server failed");
  }

  private serverWorkingDirectory(): string | undefined {
    return vscode.workspace.workspaceFolders?.find(
      (folder) => folder.uri.scheme === "file",
    )?.uri.fsPath;
  }

  private spawnServer(
    binaryPath: string,
    args: string[],
  ): Promise<ChildProcessWithoutNullStreams> {
    return new Promise((resolve, reject) => {
      let child: ChildProcessWithoutNullStreams;
      try {
        child = spawn(binaryPath, args, {
          stdio: ["pipe", "pipe", "pipe"],
          cwd: this.serverWorkingDirectory(),
        });
      } catch (error) {
        reject(error);
        return;
      }
      const onError = (error: Error): void => {
        child.removeListener("spawn", onSpawn);
        reject(error);
      };
      const onSpawn = (): void => {
        child.removeListener("error", onError);
        child.on("error", (error) => {
          this.output.appendLine(
            `[error] TsuzuLint language server process error: ${errorMessage(error)}`,
          );
        });
        resolve(child);
      };
      child.once("error", onError);
      child.once("spawn", onSpawn);
    });
  }

  private terminateChild(child: ChildProcessWithoutNullStreams | undefined): void {
    if (child === undefined || child.exitCode !== null || child.signalCode !== null) {
      return;
    }
    try {
      child.kill();
    } catch {
      // Process already exited or cannot be signalled.
    }
    const forceKill = setTimeout(() => {
      if (child.exitCode === null && child.signalCode === null) {
        try {
          child.kill("SIGKILL");
        } catch {
          // Process already exited.
        }
      }
    }, FORCE_KILL_DELAY_MS);
    forceKill.unref();
  }

  private async startClient(): Promise<void> {
    if (this.disposed) {
      return;
    }
    const settings = readSettings();
    const args = buildLspArgs(settings.configPath);

    this.output.appendLine(
      `[info] Starting tzlint lsp: binary=${JSON.stringify(settings.binaryPath)} args=${JSON.stringify(args)}`,
    );

    const lifecycle: ClientLifecycle = { started: false, stopping: false };
    let handle: ClientHandle | undefined;
    const serverOptions: ServerOptions = async () => {
      const child = await this.spawnServer(settings.binaryPath, args);
      if (
        this.disposed ||
        handle === undefined ||
        handle.lifecycle !== lifecycle ||
        this.handle !== handle
      ) {
        this.terminateChild(child);
        throw new Error("TsuzuLint language server start was cancelled.");
      }
      handle.process = child;
      return child;
    };

    const client = new TzlintLanguageClient(
      "tzlint",
      "TsuzuLint",
      serverOptions,
      this.clientOptions(settings, lifecycle),
    );
    handle = { client, process: undefined, lifecycle };
    this.handle = handle;

    let timer: NodeJS.Timeout | undefined;
    try {
      await Promise.race([
        client.start(),
        new Promise<never>((_resolve, reject) => {
          timer = setTimeout(() => {
            reject(
              new Error(
                `timed out after ${START_TIMEOUT_MS}ms waiting for initialize response`,
              ),
            );
          }, START_TIMEOUT_MS);
        }),
      ]);
      lifecycle.started = true;
      this.output.appendLine("[info] TsuzuLint language server started.");
    } catch (error) {
      if (this.handle === handle) {
        this.handle = undefined;
      }
      lifecycle.stopping = true;
      if (handle !== undefined) {
        this.terminateChild(handle.process);
        handle.process = undefined;
      }
      if (!this.disposed) {
        this.reportStartFailure(settings.binaryPath, error);
      }
    } finally {
      if (timer !== undefined) {
        clearTimeout(timer);
      }
    }
  }

  private async stopClient(): Promise<void> {
    const handle = this.handle;
    this.handle = undefined;
    if (handle === undefined) {
      return;
    }
    handle.lifecycle.stopping = true;
    try {
      if (handle.client.state === State.Running) {
        await handle.client.stop();
      }
    } catch (error) {
      this.output.appendLine(
        `[error] Failed to stop TsuzuLint language server: ${errorMessage(error)}`,
      );
    } finally {
      this.terminateChild(handle.process);
      handle.process = undefined;
    }
  }

  private clientOptions(
    settings: ExtensionSettings,
    lifecycle: ClientLifecycle,
  ): LanguageClientOptions {
    return {
      documentSelector: buildDocumentSelector(),
      diagnosticCollectionName: "tzlint",
      outputChannel: this.output,
      revealOutputChannelOn: RevealOutputChannelOn.Never,
      initializationFailedHandler: (error) => {
        if (isBinaryNotFoundError(error)) {
          this.reportMissingBinary(settings.binaryPath);
          return false;
        }
        this.reportServerError(
          `init:${settings.binaryPath}:${errorMessage(error)}`,
          `TsuzuLint language server failed to initialize: ${errorMessage(error)}`,
        );
        return false;
      },
      errorHandler: this.createErrorHandler(settings.binaryPath, lifecycle),
    };
  }

  private createErrorHandler(
    binaryPath: string,
    lifecycle: ClientLifecycle,
  ): ErrorHandler {
    return {
      error: (error, _message, count): ErrorHandlerResult => {
        if (isBinaryNotFoundError(error)) {
          this.reportMissingBinary(binaryPath);
          return { action: ErrorAction.Shutdown, handled: true };
        }
        if (count !== undefined && count > 3) {
          if (lifecycle.started) {
            this.notifyServerStopped();
          }
          return { action: ErrorAction.Shutdown, handled: true };
        }
        return { action: ErrorAction.Continue };
      },
      closed: (): CloseHandlerResult => {
        if (this.disposed || lifecycle.stopping || !lifecycle.started) {
          return { action: CloseAction.DoNotRestart, handled: true };
        }
        this.notifyServerStopped();
        return {
          action: CloseAction.DoNotRestart,
          handled: true,
          message:
            'TsuzuLint language server stopped. Run "TsuzuLint: Restart Language Server" to restart it.',
        };
      },
    };
  }

  private notifyServerStopped(): void {
    if (this.disposed) {
      return;
    }
    this.output.appendLine("[error] TsuzuLint language server stopped unexpectedly.");
    void vscode.window
      .showWarningMessage(
        'TsuzuLint: the language server stopped unexpectedly. Run "TsuzuLint: Restart Language Server" to restart it.',
        "Restart Server",
        "Open Log",
      )
      .then((choice) => {
        if (choice === "Restart Server") {
          void this.commandRestartServer();
        } else if (choice === "Open Log") {
          this.output.show(true);
        }
      });
  }

  private reportStartFailure(binaryPath: string, error: unknown): void {
    if (isBinaryNotFoundError(error)) {
      this.reportMissingBinary(binaryPath);
      return;
    }
    this.reportServerError(
      `start:${binaryPath}:${errorMessage(error)}`,
      `TsuzuLint language server failed to start: ${errorMessage(error)}`,
    );
  }

  private reportMissingBinary(binaryPath: string): void {
    if (this.reportedMissingBinaries.has(binaryPath)) {
      return;
    }
    this.reportedMissingBinaries.add(binaryPath);
    const message = missingBinaryMessage(binaryPath);
    this.output.appendLine(`[error] ${message}`);
    void vscode.window
      .showWarningMessage(`TsuzuLint: ${message}`, "Open Settings", "Open Log")
      .then((choice) => {
        if (choice === "Open Settings") {
          void vscode.commands.executeCommand(
            "workbench.action.openSettings",
            "tzlint.binaryPath",
          );
        } else if (choice === "Open Log") {
          this.output.show(true);
        }
      });
  }

  private reportServerError(key: string, message: string): void {
    if (this.reportedErrors.has(key)) {
      return;
    }
    this.reportedErrors.add(key);
    this.output.appendLine(`[error] ${message}`);
    void vscode.window
      .showWarningMessage(`TsuzuLint: ${message}`, "Open Log")
      .then((choice) => {
        if (choice === "Open Log") {
          this.output.show(true);
        }
      });
  }

  private handleConfigurationChange(event: vscode.ConfigurationChangeEvent): void {
    if (
      !event.affectsConfiguration("tzlint.binaryPath") &&
      !event.affectsConfiguration("tzlint.configPath")
    ) {
      return;
    }
    void this.scheduleRestart("configuration changed");
  }

  private async resolveDocument(uri?: unknown): Promise<vscode.TextDocument | undefined> {
    if (isVscodeUri(uri)) {
      const key = uri.toString();
      const open = vscode.workspace.textDocuments.find(
        (candidate) => candidate.uri.toString() === key,
      );
      if (open !== undefined) {
        return open;
      }
      try {
        return await vscode.workspace.openTextDocument(uri);
      } catch {
        return undefined;
      }
    }
    return vscode.window.activeTextEditor?.document;
  }

  private async requireSupportedDocument(
    uri?: unknown,
  ): Promise<vscode.TextDocument | undefined> {
    const document = await this.resolveDocument(uri);
    if (document === undefined) {
      void vscode.window.showInformationMessage(
        "TsuzuLint: open a Markdown, CSV, or TSV document to run this command.",
      );
      return undefined;
    }
    if (!isSupportedDocument(document)) {
      void vscode.window.showInformationMessage(
        "TsuzuLint: the active document is not a supported Markdown, CSV, or TSV document.",
      );
      return undefined;
    }
    return document;
  }

  async commandLint(uri?: unknown): Promise<boolean> {
    const document = await this.requireSupportedDocument(uri);
    if (document === undefined) {
      return false;
    }
    return this.requestLint(document);
  }

  async commandFix(uri?: unknown): Promise<boolean> {
    const document = await this.requireSupportedDocument(uri);
    if (document === undefined) {
      return false;
    }
    return this.applyFixAll(document);
  }

  async commandFixAll(uri?: unknown): Promise<boolean> {
    const document = await this.requireSupportedDocument(uri);
    if (document === undefined) {
      return false;
    }
    return this.applyFixAll(document);
  }

  async commandRestartServer(): Promise<void> {
    await this.scheduleRestart("manual restart");
  }

  private runningClient(): LanguageClient | undefined {
    const handle = this.handle;
    if (
      handle === undefined ||
      !handle.lifecycle.started ||
      handle.client.state !== State.Running
    ) {
      return undefined;
    }
    return handle.client;
  }

  private async requestLint(document: vscode.TextDocument): Promise<boolean> {
    const client = this.runningClient();
    if (client === undefined) {
      this.reportServerUnavailable();
      return false;
    }
    try {
      await client.sendNotification(DidSaveTextDocumentNotification.type, {
        textDocument: { uri: document.uri.toString() },
        text: document.getText(),
      });
      return true;
    } catch (error) {
      this.reportServerError(
        `lint:${errorMessage(error)}`,
        `TsuzuLint could not request diagnostics: ${errorMessage(error)}`,
      );
      return false;
    }
  }

  private async applyFixAll(document: vscode.TextDocument): Promise<boolean> {
    if (this.runningClient() === undefined) {
      this.reportServerUnavailable();
      return false;
    }
    const version = document.version;
    try {
      const range = new vscode.Range(
        document.positionAt(0),
        document.positionAt(document.getText().length),
      );
      const actions = await vscode.commands.executeCommand<vscode.CodeAction[]>(
        "vscode.executeCodeActionProvider",
        document.uri,
        range,
        SOURCE_FIX_ALL.value,
      );
      const fixAllEdit = (actions ?? [])
        .filter(
          (action) =>
            action.kind !== undefined &&
            action.kind.value === SOURCE_FIX_ALL.value &&
            action.edit !== undefined,
        )
        .map((action) => action.edit)
        .find((edit): edit is vscode.WorkspaceEdit => edit !== undefined);

      if (fixAllEdit === undefined) {
        if (this.runningClient() === undefined) {
          this.reportServerUnavailable();
          return false;
        }
        void vscode.window.showInformationMessage(
          "TsuzuLint: no fixes available for this document.",
        );
        return false;
      }

      if (document.isClosed || document.version !== version) {
        void vscode.window.showInformationMessage(
          "TsuzuLint: the document changed before fixes were applied. Run Fix All again.",
        );
        return false;
      }

      const applied = await vscode.workspace.applyEdit(fixAllEdit);
      if (!applied) {
        void vscode.window.showWarningMessage("TsuzuLint: could not apply fixes.");
        return false;
      }
      return true;
    } catch (error) {
      this.reportServerError(
        `fix:${errorMessage(error)}`,
        `TsuzuLint could not compute fixes: ${errorMessage(error)}`,
      );
      return false;
    }
  }

  private reportServerUnavailable(): void {
    const { binaryPath } = readSettings();
    if (this.reportedMissingBinaries.has(binaryPath)) {
      return;
    }
    const handle = this.handle;
    if (handle !== undefined && handle.client.state === State.Starting) {
      void vscode.window.showInformationMessage(
        "TsuzuLint: the language server is still starting. Try again once it is running.",
      );
      return;
    }
    this.reportServerError(
      "server-unavailable",
      'the language server is not running. Run "TsuzuLint: Restart Language Server" to start it.',
    );
  }
}

let controller: TzlintClientController | undefined;

export function activate(context: vscode.ExtensionContext): void {
  controller = new TzlintClientController();
  context.subscriptions.push(controller);
}

export async function deactivate(): Promise<void> {
  const current = controller;
  controller = undefined;
  if (current !== undefined) {
    await current.disposeAsync();
  }
}
