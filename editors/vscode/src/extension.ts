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
  isSupportedLanguage,
  missingBinaryMessage,
  normalizeBinaryPath,
} from "./lspConfig";

const SOURCE_FIX_ALL = vscode.CodeActionKind.SourceFixAll.append("tzlint");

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
  private client: LanguageClient | undefined;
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

  private async startClient(): Promise<void> {
    if (this.disposed) {
      return;
    }
    const settings = readSettings();
    const args = buildLspArgs(settings.configPath);

    this.output.appendLine(
      `[info] Starting tzlint lsp: binary=${JSON.stringify(settings.binaryPath)} args=${JSON.stringify(args)}`,
    );

    // `vscode-languageclient` appends `--stdio` when `transport` is explicitly set to
    // `TransportKind.stdio`. Omitting `transport` selects the same stdio transport without
    // adding an argument that `tzlint lsp` does not accept.
    const serverOptions: ServerOptions = {
      command: settings.binaryPath,
      args,
    };

    const client = new TzlintLanguageClient(
      "tzlint",
      "TsuzuLint",
      serverOptions,
      this.clientOptions(settings),
    );
    this.client = client;

    try {
      await client.start();
      this.output.appendLine("[info] TsuzuLint language server started.");
    } catch (error) {
      if (this.client === client) {
        this.client = undefined;
      }
      this.reportStartFailure(settings.binaryPath, error);
    }
  }

  private async stopClient(): Promise<void> {
    const client = this.client;
    this.client = undefined;
    if (client === undefined) {
      return;
    }
    if (client.state !== State.Running) {
      return;
    }
    try {
      await client.stop();
    } catch (error) {
      this.output.appendLine(
        `[error] Failed to stop TsuzuLint language server: ${errorMessage(error)}`,
      );
    }
  }

  private clientOptions(settings: ExtensionSettings): LanguageClientOptions {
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
      errorHandler: this.createErrorHandler(settings.binaryPath),
    };
  }

  private createErrorHandler(binaryPath: string): ErrorHandler {
    return {
      error: (error, _message, count): ErrorHandlerResult => {
        if (isBinaryNotFoundError(error)) {
          this.reportMissingBinary(binaryPath);
          return { action: ErrorAction.Shutdown, handled: true };
        }
        if (count !== undefined && count > 3) {
          return { action: ErrorAction.Shutdown, handled: true };
        }
        return { action: ErrorAction.Continue };
      },
      closed: (): CloseHandlerResult => {
        if (this.disposed) {
          return { action: CloseAction.DoNotRestart, handled: true };
        }
        return {
          action: CloseAction.DoNotRestart,
          handled: true,
          message:
            'TsuzuLint language server stopped. Run "TsuzuLint: Restart Language Server" to restart it.',
        };
      },
    };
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
    if (!isSupportedLanguage(document.languageId)) {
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

  private async requestLint(document: vscode.TextDocument): Promise<boolean> {
    const client = this.client;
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
        void vscode.window.showInformationMessage(
          "TsuzuLint: no fixes available for this document.",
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
