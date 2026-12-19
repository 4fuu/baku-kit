export type PollErrorKind = 'network' | 'timeout' | 'http' | 'invalid';

export class PollError extends Error {
  readonly kind: PollErrorKind;
  readonly status: number | null;

  constructor(kind: PollErrorKind, message: string, status: number | null = null) {
    super(message);
    this.name = 'PollError';
    this.kind = kind;
    this.status = status;
  }
}

export interface PollFailureMeta {
  consecutiveFailures: number;
  willRetryInMs: number;
}

export interface PollSuccessMeta {
  requestUrl: string;
  receivedAt: number;
}

export interface ManifestPollerOptions<T> {
  manifestUrl: string;
  parse: (raw: unknown) => T;
  onData: (value: T, meta: PollSuccessMeta) => void;
  onFailure: (error: PollError, meta: PollFailureMeta) => void;
  intervalMs?: number;
  requestTimeoutMs?: number;
  backoffMs?: readonly number[];
  fetchImpl?: typeof fetch;
}

const DEFAULT_BACKOFF = [1000, 2000, 4000, 6000] as const;

function isAbortError(reason: unknown): boolean {
  return reason instanceof DOMException ? reason.name === 'AbortError' : (reason as { name?: string } | null)?.name === 'AbortError';
}

/**
 * Serialized, read-only polling loop. Only one manifest request is in flight at
 * a time, every request bypasses HTTP caches, and a rollback to a lower
 * sequence is accepted because each completed poll is the newest observation.
 */
export class ManifestPoller<T> {
  private readonly manifestUrl: string;
  private readonly parse: (raw: unknown) => T;
  private readonly onData: (value: T, meta: PollSuccessMeta) => void;
  private readonly onFailure: (error: PollError, meta: PollFailureMeta) => void;
  private readonly intervalMs: number;
  private readonly requestTimeoutMs: number;
  private readonly backoffMs: readonly number[];
  private readonly fetchImpl: typeof fetch;

  private running = false;
  private generation = 0;
  private failures = 0;
  private nonce = 0;
  private inFlight = false;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private controller: AbortController | null = null;

  constructor(options: ManifestPollerOptions<T>) {
    this.manifestUrl = options.manifestUrl;
    this.parse = options.parse;
    this.onData = options.onData;
    this.onFailure = options.onFailure;
    this.intervalMs = options.intervalMs ?? 1000;
    this.requestTimeoutMs = options.requestTimeoutMs ?? 6000;
    this.backoffMs = options.backoffMs ?? DEFAULT_BACKOFF;
    this.fetchImpl = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
  }

  get isRunning(): boolean {
    return this.running;
  }

  get isInFlight(): boolean {
    return this.inFlight;
  }

  start(): void {
    if (this.running) {
      return;
    }
    this.running = true;
    this.generation += 1;
    void this.poll();
  }

  stop(): void {
    this.running = false;
    this.generation += 1;
    this.clearTimer();
    this.controller?.abort();
    this.controller = null;
    this.inFlight = false;
  }

  /** Skip the remaining wait and poll immediately when no request is active. */
  pollNow(): void {
    if (!this.running || this.inFlight) {
      return;
    }
    this.clearTimer();
    void this.poll();
  }

  private clearTimer(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private schedule(delayMs: number): void {
    if (!this.running) {
      return;
    }
    this.clearTimer();
    const generation = this.generation;
    this.timer = setTimeout(() => {
      this.timer = null;
      if (this.running && generation === this.generation) {
        void this.poll();
      }
    }, delayMs);
  }

  private nextRequestUrl(): string {
    this.nonce += 1;
    const url = new URL(this.manifestUrl);
    url.searchParams.set('_', String(this.nonce));
    return url.href;
  }

  private async poll(): Promise<void> {
    if (!this.running || this.inFlight) {
      return;
    }
    const generation = this.generation;
    const requestUrl = this.nextRequestUrl();
    const controller = new AbortController();
    this.controller = controller;
    this.inFlight = true;
    let timedOut = false;
    const timeout = setTimeout(() => {
      timedOut = true;
      controller.abort();
    }, this.requestTimeoutMs);

    try {
      const response = await this.fetchImpl(requestUrl, {
        cache: 'no-store',
        headers: { Accept: 'application/json' },
        signal: controller.signal,
      });
      if (generation !== this.generation) {
        return;
      }
      if (!response.ok) {
        throw new PollError('http', `Manifest request failed (HTTP ${response.status})`, response.status);
      }

      let raw: unknown;
      try {
        raw = await response.json();
      } catch (reason) {
        if (timedOut) {
          throw new PollError('timeout', 'Manifest request timed out');
        }
        if (isAbortError(reason)) {
          throw reason;
        }
        throw new PollError('invalid', 'Manifest is not valid JSON');
      }
      if (generation !== this.generation) {
        return;
      }

      let value: T;
      try {
        value = this.parse(raw);
      } catch (reason) {
        throw new PollError('invalid', reason instanceof Error ? reason.message : 'Manifest has an unexpected shape');
      }

      this.failures = 0;
      this.inFlight = false;
      this.controller = null;
      this.onData(value, { requestUrl, receivedAt: Date.now() });
      this.schedule(this.intervalMs);
    } catch (reason) {
      if (generation !== this.generation) {
        return;
      }
      this.inFlight = false;
      this.controller = null;
      this.failures += 1;
      const backoffIndex = Math.min(this.failures - 1, this.backoffMs.length - 1);
      const willRetryInMs = this.backoffMs[backoffIndex] ?? this.intervalMs;
      const error = this.toPollError(reason, timedOut);
      this.onFailure(error, { consecutiveFailures: this.failures, willRetryInMs });
      this.schedule(willRetryInMs);
    } finally {
      clearTimeout(timeout);
      if (generation === this.generation) {
        this.inFlight = false;
      }
    }
  }

  private toPollError(reason: unknown, timedOut: boolean): PollError {
    if (reason instanceof PollError) {
      return reason;
    }
    if (timedOut) {
      return new PollError('timeout', 'Manifest request timed out');
    }
    if (isAbortError(reason)) {
      return new PollError('network', 'Manifest request was interrupted');
    }
    const message = reason instanceof Error && reason.message.length > 0 ? reason.message : 'Network request failed';
    return new PollError('network', `Manifest is unreachable (${message})`);
  }
}
