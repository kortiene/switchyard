// Public Pi admission APIs plus application documents; no private storage tables or mission transitions.
import { BACKGROUND_CONTEXT, withAbortSignal } from '@earendil-works/chord/context';
import { type Models } from '@earendil-works/pi-ai/models';
import { ConversationBusy, ConversationIdle, createRegistry, defineDoc, defineDocFamily, defineExtension,
  Harness, SessionFailed, StorageRequestError, type Conversation, type SubmissionDraft, type ToolRegistration } from '@earendil-works/pi-durable';
import { SqliteStorage, type SqliteDatabase } from '@earendil-works/pi-durable/storage/sqlite';
import { openNodeSqliteDatabase } from '@earendil-works/pi-durable/storage/sqlite/node';
import { ADAPTER, canonical, CAPABILITIES, DEADLINE_MS, hash, MAX_FRAME, MAX_PENDING, PROTOCOL, ProtocolError, SOURCE,
  type Binding, type Frame, type Json } from './protocol.ts';

const Session = defineDoc({ kind: 'switchyard.bridge.session', scope: 'session', version: 1,
  initial: () => ({ missionId: '', attemptId: '', sessionId: '', generation: 0, source: SOURCE, adapter: ADAPTER, stopCommand: '' }),
  checkpointWhen: () => true });
// Read-only view of pi-durable's live document (LiveDoc: kind pi.live,
// version 3, conversation scope, history latest, fork initial). `run` is set
// by startRun and cleared only by endRun. checkpointWhen stays false so a
// snapshot never writes or deletes `run`.
const PiLive = defineDoc({ kind: 'pi.live', scope: 'conversation', version: 3, history: 'latest', fork: 'initial',
  initial: () => ({}),
  checkpointWhen: () => false });
const Command = defineDocFamily({ kind: 'switchyard.bridge.command', scope: 'session', version: 1, family: true,
  initial: (_seed: null) => ({ hash: '', method: '', receipt: '', settled: false as boolean }), checkpointWhen: () => true });

// Trusted conformance barriers only; never selected by a frame or model input.
export type RuntimeBarriers = {
  databaseOpened?: (database: SqliteDatabase) => void;
  beforeAdmission?: () => void | Promise<void>;
  afterAdmission?: () => void | Promise<void>;
  beforeAbortRecorded?: () => void | Promise<void>;
  afterAbortRecorded?: (fresh: boolean) => void | Promise<void>;
  beforeAbortSettled?: () => void | Promise<void>;
  afterAbortSettled?: () => void | Promise<void>;
  beforeCloseCheck?: () => void | Promise<void>;
  beforeClose?: () => void | Promise<void>;
};

export class Runtime {
  private binding: Binding;
  private database: string;
  private models: Models;
  private tools: ToolRegistration[];
  private harness?: Harness;
  private root?: Conversation;
  private negotiated = false;
  private opening = false;
  private closePending = false;
  private closing = false;
  private sessionFailed = false;
  private activeCalls = 0;
  private failSession!: (error: unknown) => void;
  // Storage can fail in the scheduler without an outstanding host request.
  readonly failed = new Promise<unknown>(resolve => { this.failSession = resolve; });
  private barriers: RuntimeBarriers;
  private model: { provider: string; modelId: string };
  private aborts = new Map<string, { hash: string; promise: Promise<Json> }>();
  constructor(database: string, binding: Binding, models: Models, tools: ToolRegistration[], barriers: RuntimeBarriers = {},
    model: { provider: string; modelId: string } = { provider: 'faux', modelId: 'faux-1' }) {
    this.database = database; this.binding = binding; this.models = models; this.tools = tools; this.barriers = barriers;
    this.model = model;
  }

  async dispatch(frame: Frame): Promise<Json> {
    const params = frame.params ?? {};
    canonical(params);
    if (frame.method === 'runtime.hello') {
      if (this.negotiated || params.source !== SOURCE || params.adapter !== ADAPTER
        || params.maxFrame !== MAX_FRAME || params.maxPending !== MAX_PENDING) {
        throw new ProtocolError('unsupported_capability');
      }
      if (!Array.isArray(params.capabilities) || params.capabilities.some(c => !CAPABILITIES.includes(String(c)))) {
        throw new ProtocolError('unsupported_capability');
      }
      this.negotiated = true;
      return { protocol: PROTOCOL, source: SOURCE, adapter: ADAPTER, node: process.versions.node, maxFrame: MAX_FRAME,
        maxPending: MAX_PENDING, deadlineMs: DEADLINE_MS, capabilities: CAPABILITIES, storage: 'sqlite-full' };
    }
    if (!this.negotiated) throw new ProtocolError('handshake_required');
    if (frame.method === 'runtime.open') {
      if (Object.keys(params).some(key => key !== 'requireExisting')
        || (params.requireExisting !== undefined && typeof params.requireExisting !== 'boolean')) throw new ProtocolError('invalid_params');
      return this.open(params.requireExisting === true);
    }
    if (!this.root || !this.harness || this.closing) throw new ProtocolError('session_unavailable');
    // A close that is still checking storage is retryable. Only an admitted close is terminal.
    if (this.closePending) throw new ProtocolError('busy', 'retry');
    if (frame.method === 'runtime.close') {
      this.validateCommand(frame);
      if (Object.keys(params).length) throw new ProtocolError('invalid_params');
      return this.close();
    }
    // Include readers: closing storage must not race an already admitted call,
    // even when Pi has no tasks (for example between the two abort commits).
    this.activeCalls++;
    try { return await this.dispatchOpen(frame, params); }
    finally { this.activeCalls--; }
  }

  private validateCommand(frame: Frame) {
    if (typeof frame.commandId !== 'string' || frame.commandId.length === 0 || frame.commandId.length > 256) {
      throw new ProtocolError('invalid_command');
    }
  }

  private async close(): Promise<Json> {
    // Checks stay retryable. `closing` starts only after they pass, and a throw
    // from this block — snapshot, inspect, or the check barrier — cannot leave it set.
    this.closePending = true;
    try {
      if (this.barriers.beforeCloseCheck) await this.barriers.beforeCloseCheck();
      if (this.activeCalls > 0) throw new ProtocolError('busy', 'retry');
      const state = await this.harness!.snapshot(Session, BACKGROUND_CONTEXT);
      const inspection = await this.harness!.inspect(BACKGROUND_CONTEXT);
      // A restart has no in-memory calls but may retain an unfinished stop.
      if (this.activeCalls > 0 || state?.stopCommand || inspection.tasks.length > 0 || inspection.submissions.length > 0) {
        throw new ProtocolError('busy', 'retry');
      }
    } finally {
      this.closePending = false;
    }
    this.closing = true;
    try {
      await this.barriers.beforeClose?.();
      await this.harness!.close(withAbortSignal(AbortSignal.timeout(DEADLINE_MS), BACKGROUND_CONTEXT));
      // Closing is terminal for this connection, not evidence of OS quiescence.
      return { closed: true };
    } catch (error) {
      // A storage failure may already have marked the session terminal.
      if (!this.sessionFailed) this.closing = false;
      throw error;
    }
  }

  private async dispatchOpen(frame: Frame, params: Record<string, Json>): Promise<Json> {
    if (frame.method === 'runtime.inspect' || frame.method === 'runtime.watch') {
      const snapshot = await this.inspect(params);
      // Snapshot polling is explicit. This adapter does not advertise lossless event replay.
      return frame.method === 'runtime.watch' ? { resyncRequired: true, snapshot } : snapshot;
    }
    if (!['runtime.submit', 'runtime.steer', 'runtime.abort'].includes(frame.method ?? '')) {
      throw new ProtocolError('unsupported_method');
    }
    this.validateCommand(frame);
    // Keep S1's full canonical command under the Pi conflict hash, including
    // abort/continue payloads that otherwise have identical Pi parameters.
    if (params.hostCommand !== undefined) {
      const host = params.hostCommand as { payload?: Record<string, Json>; payloadHash?: string };
      if (!host || !host.payload || typeof host.payloadHash !== 'string'
        || hash(host.payload) !== host.payloadHash || host.payload.missionId !== this.binding.missionId
        || host.payload.attemptId !== this.binding.attemptId) throw new ProtocolError('host_command_mismatch');
    }
    if (frame.method === 'runtime.abort' && Object.keys(params).some(key => key !== 'hostCommand')) throw new ProtocolError('invalid_params');
    const payloadHash = hash({ method: frame.method, params });
    try {
      if (frame.method === 'runtime.abort') return await this.abort(frame.commandId!, payloadHash);
      return await this.submit(frame.commandId!, frame.method!, payloadHash, params);
    } catch (error) {
      if (error instanceof ConversationIdle) throw new ProtocolError('idle', 'rejected');
      // Busy is retryable: a Continue racing a running turn is sent again later.
      if (error instanceof ConversationBusy) throw new ProtocolError('busy', 'retry');
      throw error;
    }
  }

  private async open(requireExisting: boolean): Promise<Json> {
    if (this.harness || this.opening) throw new ProtocolError('already_open');
    this.opening = true;
    const database = await openNodeSqliteDatabase(this.database);
    await database.exec('PRAGMA synchronous = FULL');
    const mode = await database.get<{ synchronous: number }>('PRAGMA synchronous');
    if (mode?.synchronous !== 2) throw new Error('SQLite durability unavailable');
    this.barriers.databaseOpened?.(database);
    const registry = createRegistry();
    registry.install(defineExtension({ name: 'switchyard-forwarders', tools: this.tools }));
    const fail = (error: unknown) => {
      if (this.sessionFailed) return;
      this.sessionFailed = true;
      this.closing = true;
      this.failSession(error);
    };
    const harness = await Harness.open(await SqliteStorage.open(database), {
      models: this.models, registry,
      // `closed` waits for task invocations to join. An uncooperative tool can
      // prevent that forever, so surface the fatal report as soon as it occurs.
      onReport: report => { if (report.kind === 'storage_failed') fail(report.error); },
      ...harnessSettings(process.env.SWITCHYARD_BRIDGE_EGRESS === 'model-socket'),
    }, BACKGROUND_CONTEXT);
    this.harness = harness;
    void harness.closed.then(end => {
      if (end.kind === 'failed') fail(end.error);
    }, fail);
    await harness.commit(async tx => {
      const state = await tx.doc(Session);
      if (requireExisting && !state.sessionId) throw new ProtocolError('session_missing');
      if (state.sessionId && (state.sessionId !== this.binding.sessionId || state.missionId !== this.binding.missionId
        || state.attemptId !== this.binding.attemptId || state.source !== SOURCE || state.adapter !== ADAPTER)) throw new ProtocolError('binding_mismatch');
      if (state.sessionId && this.binding.generation <= state.generation) throw new ProtocolError('stale_generation');
      // Host generation only. Do not clear `pi.live.run`. startRun writes it
      // (generation.ts:1149 onto live.ts:194). Only endRun deletes live.run
      // and live.generation (live.ts:290, :312, :314). A killed bridge never
      // calls endRun. With a model endpoint the host admits unsettled_turn
      // before replay, so a mid-stream kill is not re-sent (generation.ts:265,
      // :494-534). With no endpoint, only a tool that is still open and has
      // no receipt is unsettled_turn. A present run with no taskId is still
      // reported as `pi.live.run`.
      Object.assign(state, this.binding);
    }, BACKGROUND_CONTEXT);
    this.root = await harness.root(BACKGROUND_CONTEXT, { agent: { model: this.model, tools: this.tools } });
    // Opening and inspection never resume interrupted tools. Replaying an authorized
    // submission or abort is the explicit scheduling step after outbox reconciliation.
    return { opened: true, conversationId: String(this.root.id), source: SOURCE, scheduling: 'paused' };
  }

  private async submit(commandId: string, method: string, payloadHash: string, params: Record<string, Json>): Promise<Json> {
    const harness = this.harness!;
    const root = this.root!;
    if (Object.keys(params).some(key => !['content', 'type', 'hostCommand'].includes(key))) throw new ProtocolError('invalid_params');
    let draft: SubmissionDraft;
    const requestId = canonical([this.binding.attemptId, commandId]);
    if (params.type === 'continue' && method === 'runtime.submit') {
      if (params.content !== undefined) throw new ProtocolError('invalid_params');
      draft = { type: 'continue', requestId };
    } else {
      if (params.type !== 'input' || typeof params.content !== 'string') throw new ProtocolError('invalid_params');
      draft = { type: 'input', content: params.content, requestId, whenBusy: method === 'runtime.steer' ? 'steer' : 'reject',
        ...(method === 'runtime.steer' ? { whenIdle: 'reject' as const } : {}) };
    }
    await this.barriers.beforeAdmission?.();
    const admitted = await harness.commit(async tx => {
      if (this.closing) throw new ProtocolError('session_unavailable');
      const state = await tx.doc(Session);
      const command = await tx.doc(Command, commandId, null);
      if (command.hash && (command.hash !== payloadHash || command.method !== method)) throw new ProtocolError('command_conflict');
      if (state.stopCommand) throw new ProtocolError('stopping', 'rejected');
      if (command.receipt) return { receipt: command.receipt, fresh: false };
      const id = await root.submit(tx, draft);
      command.hash = payloadHash; command.method = method; command.receipt = String(id); command.settled = true;
      return { receipt: command.receipt, fresh: true };
    }, BACKGROUND_CONTEXT);
    // Only a new admission is a crash point. Replaying an existing receipt must
    // stay alive so recovery can resume that submission with the fixture armed.
    if (admitted.fresh) await this.barriers.afterAdmission?.();
    harness.resume();
    return { receiptId: admitted.receipt, commandId, requestId, payloadHash, admitted: true };
  }

  private async abort(commandId: string, payloadHash: string): Promise<Json> {
    // The document deduplicates settled commands across restarts. Within one
    // process, two copies must also share the *running* cancellation: a delayed
    // second root.abort could otherwise cancel work admitted after the first
    // copy settled and cleared stopCommand.
    const pending = this.aborts.get(commandId);
    if (pending) {
      if (pending.hash !== payloadHash) throw new ProtocolError('command_conflict');
      return pending.promise;
    }
    const promise = this.performAbort(commandId, payloadHash).finally(() => { this.aborts.delete(commandId); });
    this.aborts.set(commandId, { hash: payloadHash, promise });
    return promise;
  }

  private async performAbort(commandId: string, payloadHash: string): Promise<Json> {
    const harness = this.harness!;
    await this.barriers.beforeAbortRecorded?.();
    const complete = await harness.commit(async tx => {
      const state = await tx.doc(Session);
      const command = await tx.doc(Command, commandId, null);
      if (command.hash && (command.hash !== payloadHash || command.method !== 'runtime.abort')) throw new ProtocolError('command_conflict');
      if (command.settled) return { settled: true, fresh: false };
      if (state.stopCommand && state.stopCommand !== commandId) throw new ProtocolError('stopping', 'rejected');
      const fresh = !command.hash;
      state.stopCommand = commandId;
      command.hash = payloadHash; command.method = 'runtime.abort'; command.receipt = commandId;
      return { settled: false, fresh };
    }, BACKGROUND_CONTEXT);
    if (!complete.settled) {
      await this.barriers.afterAbortRecorded?.(complete.fresh);
      const deadline = AbortSignal.timeout(DEADLINE_MS);
      try {
        await this.root!.abort(withAbortSignal(deadline, BACKGROUND_CONTEXT), { background: true });
      } catch (error) {
        // Pi does not promise the rejection is `deadline.reason` itself. A fired
        // deadline with no storage error is an uncooperative timeout. A SQLite
        // or session failure stays fatal even if that deadline also elapsed.
        if (deadline.aborted && !observedStorageError(error)) throw new ProtocolError('cancellation_timeout', 'uncertain');
        throw error;
      }
      await this.barriers.beforeAbortSettled?.();
      await harness.commit(async tx => {
        const state = await tx.doc(Session);
        const command = await tx.doc(Command, commandId, null);
        command.settled = true; state.stopCommand = '';
      }, BACKGROUND_CONTEXT);
      await this.barriers.afterAbortSettled?.();
    }
    return { commandId, accepted: true, runtimeSettled: true };
  }

  private async inspect(params: Record<string, Json>): Promise<Json> {
    const ids = params.commandIds ?? [];
    if (!Array.isArray(ids) || ids.length > 32 || ids.some(id => typeof id !== 'string' || id.length > 256)) {
      throw new ProtocolError('invalid_params');
    }
    const commands: Json[] = [];
    for (const id of ids as string[]) {
      const record = await this.harness!.snapshot(Command, id, BACKGROUND_CONTEXT);
      const submission = await this.harness!.commit(tx => tx.submissionByRequest(this.root!.id,
        canonical([this.binding.attemptId, id])), BACKGROUND_CONTEXT);
      commands.push({ commandId: id, receipt: record ? { ...record } : null,
        status: submission?.status ?? null,
        reason: submission && 'reason' in submission ? String(submission.reason) : null });
    }
    const inspection = await this.harness!.inspect(BACKGROUND_CONTEXT);
    const state = await this.harness!.snapshot(Session, BACKGROUND_CONTEXT);
    const live = await this.harness!.snapshot(PiLive, this.root!.id, BACKGROUND_CONTEXT);
    return { source: SOURCE, scheduling: inspection.scheduling, commands, stopping: !!state?.stopCommand,
      runtimeIdle: inspection.tasks.length === 0, liveTaskCount: inspection.tasks.length,
      unsettledSubmissionCount: inspection.submissions.length,
      liveRun: liveRunName((live as { run?: unknown } | undefined)?.run),
      runFailure: runFailureName((live as { runFailure?: unknown } | undefined)?.runFailure) };
  }
}

/** Endpoint missions disable pi-durable retries. `restartLimit` stays at the default. No endpoint keeps every default. */
export function harnessSettings(modelEndpoint: boolean): { settings: {
  retry: { enabled: false, maxRetries: 0 },
  stream: { maxRetries: 0 },
} } | Record<string, never> {
  if (!modelEndpoint) return {};
  return { settings: { retry: { enabled: false, maxRetries: 0 }, stream: { maxRetries: 0 } } };
}

function runFailureName(failure: unknown): string | null {
  if (failure == null || typeof failure !== 'object') return null;
  const reason = (failure as { reason?: unknown }).reason;
  if (typeof reason === 'string' && reason.length > 0) return reason;
  return 'unanswered';
}

function liveRunName(run: unknown): string | null {
  if (run == null || typeof run !== 'object') return null;
  const taskId = (run as { taskId?: unknown }).taskId;
  if (typeof taskId === 'string' && taskId.length > 0) return taskId;
  return 'pi.live.run';
}

function observedStorageError(error: unknown, seen = new Set<unknown>()): boolean {
  if (error === null || typeof error !== 'object' || seen.has(error)) return false;
  seen.add(error);
  if (error instanceof SessionFailed || error instanceof StorageRequestError) return true;
  if (error instanceof AggregateError && error.errors.some(item => observedStorageError(item, seen))) return true;
  if (error instanceof Error) {
    const code = (error as { code?: unknown }).code;
    if (typeof code === 'string' && code.startsWith('ERR_SQLITE')) return true;
    return observedStorageError(error.cause, seen);
  }
  return false;
}
