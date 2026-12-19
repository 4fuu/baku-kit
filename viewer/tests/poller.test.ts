import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ManifestPoller, PollError, type PollFailureMeta, type PollSuccessMeta } from '../src/poller';

interface TestManifest {
  head: string;
  sequence: number;
}

function jsonResponse(value: unknown, status = 200): Response {
  return new Response(JSON.stringify(value), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

async function flush(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
}

describe('ManifestPoller', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('polls relative manifest.json serially with no-store, a fresh nonce, and a one-second idle interval', async () => {
    const fetcher = vi.fn<typeof fetch>(async () => jsonResponse({ head: 'a', sequence: 1 }));
    const data: string[] = [];
    const poller = new ManifestPoller<TestManifest>({
      manifestUrl: 'http://127.0.0.1:7400/manifest.json',
      parse: (raw) => raw as TestManifest,
      onData: (value) => data.push(value.head),
      onFailure: () => undefined,
      fetchImpl: fetcher,
    });

    poller.start();
    await flush();
    expect(fetcher).toHaveBeenCalledTimes(1);
    const firstUrl = new URL(String(fetcher.mock.calls[0]?.[0]));
    expect(firstUrl.pathname).toBe('/manifest.json');
    expect(firstUrl.searchParams.get('_')).toBe('1');
    expect(fetcher.mock.calls[0]?.[1]).toMatchObject({ cache: 'no-store', headers: { Accept: 'application/json' } });
    expect(data).toEqual(['a']);

    await vi.advanceTimersByTimeAsync(999);
    await flush();
    expect(fetcher).toHaveBeenCalledTimes(1);

    await vi.advanceTimersByTimeAsync(1);
    await flush();
    expect(fetcher).toHaveBeenCalledTimes(2);
    const secondUrl = new URL(String(fetcher.mock.calls[1]?.[0]));
    expect(secondUrl.pathname).toBe('/manifest.json');
    expect(secondUrl.searchParams.get('_')).toBe('2');
    expect(data).toEqual(['a', 'a']);
    poller.stop();
  });

  it('accepts a rollback to a lower sequence because each completed poll is the newest observation', async () => {
    const responses = [
      { head: 'rev-b', sequence: 9 },
      { head: 'rev-a', sequence: 4 },
    ];
    let index = 0;
    const fetcher = vi.fn<typeof fetch>(async () => jsonResponse(responses[Math.min(index++, responses.length - 1)]));
    const received: TestManifest[] = [];
    const poller = new ManifestPoller<TestManifest>({
      manifestUrl: 'http://127.0.0.1:7400/manifest.json',
      parse: (raw) => raw as TestManifest,
      onData: (value) => received.push(value),
      onFailure: () => undefined,
      intervalMs: 50,
      fetchImpl: fetcher,
    });

    poller.start();
    await flush();
    await vi.advanceTimersByTimeAsync(50);
    await flush();

    expect(received).toEqual([
      { head: 'rev-b', sequence: 9 },
      { head: 'rev-a', sequence: 4 },
    ]);
    poller.stop();
  });

  it('never overlaps requests, even when a response is delayed far beyond the interval', async () => {
    let resolveFetch!: (response: Response) => void;
    const fetcher = vi.fn<typeof fetch>(() => new Promise<Response>((resolve) => {
      resolveFetch = resolve;
    }));
    const events: Array<[string, string, PollSuccessMeta | PollFailureMeta]> = [];
    const poller = new ManifestPoller<TestManifest>({
      manifestUrl: 'http://127.0.0.1:7400/manifest.json',
      parse: (raw) => raw as TestManifest,
      onData: (_value, meta) => events.push(['data', 'a', meta]),
      onFailure: (_error, meta) => events.push(['failure', 'a', meta]),
      intervalMs: 100,
      requestTimeoutMs: 10_000,
      fetchImpl: fetcher,
    });

    poller.start();
    expect(poller.isInFlight).toBe(true);
    await vi.advanceTimersByTimeAsync(5000);
    expect(fetcher).toHaveBeenCalledTimes(1);

    resolveFetch(jsonResponse({ head: 'a', sequence: 1 }));
    await flush();
    expect(events).toHaveLength(1);
    expect(events[0]?.[0]).toBe('data');

    await vi.advanceTimersByTimeAsync(100);
    await flush();
    expect(fetcher).toHaveBeenCalledTimes(2);
    poller.stop();
  });

  it('backs off after failures and resets the interval after a success', async () => {
    const outcomes: Array<Response | Error> = [
      new TypeError('Failed to fetch'),
      new TypeError('Failed to fetch'),
      jsonResponse({ head: 'ok', sequence: 1 }),
    ];
    const fetcher = vi.fn<typeof fetch>(async () => {
      const next = outcomes.shift();
      if (next instanceof Error) {
        throw next;
      }
      return next ?? jsonResponse({ head: 'ok', sequence: 1 });
    });
    const failures: Array<{ kind: string; delay: number; count: number }> = [];
    const data: string[] = [];
    const poller = new ManifestPoller<TestManifest>({
      manifestUrl: 'http://127.0.0.1:7400/manifest.json',
      parse: (raw) => raw as TestManifest,
      onData: (value) => data.push(value.head),
      onFailure: (error, meta) => failures.push({ kind: error.kind, delay: meta.willRetryInMs, count: meta.consecutiveFailures }),
      intervalMs: 100,
      backoffMs: [100, 200, 400],
      fetchImpl: fetcher,
    });

    poller.start();
    await flush();
    expect(failures).toEqual([{ kind: 'network', delay: 100, count: 1 }]);
    await vi.advanceTimersByTimeAsync(100);
    await flush();
    expect(failures).toEqual([
      { kind: 'network', delay: 100, count: 1 },
      { kind: 'network', delay: 200, count: 2 },
    ]);

    await vi.advanceTimersByTimeAsync(200);
    await flush();
    expect(data).toEqual(['ok']);
    expect(fetcher).toHaveBeenCalledTimes(3);

    await vi.advanceTimersByTimeAsync(100);
    await flush();
    expect(fetcher).toHaveBeenCalledTimes(4);
    poller.stop();
  });

  it('classifies HTTP, invalid JSON, and parser failures as PollErrors', async () => {
    const outcomes: Array<Response | (() => Response)> = [
      jsonResponse({ error: 'nope' }, 503),
      new Response('not json', { status: 200 }),
      jsonResponse({ unexpected: true }),
      jsonResponse({ head: 'ok', sequence: 1 }),
    ];
    const fetcher = vi.fn<typeof fetch>(async () => {
      const next = outcomes.shift();
      return typeof next === 'function' ? next() : (next as Response);
    });
    const errors: PollError[] = [];
    const poller = new ManifestPoller<TestManifest>({
      manifestUrl: 'http://127.0.0.1:7400/manifest.json',
      parse: (raw) => {
        const value = raw as Partial<TestManifest>;
        if (typeof value.head !== 'string') {
          throw new Error('head must be a string');
        }
        return value as TestManifest;
      },
      onData: () => undefined,
      onFailure: (error) => errors.push(error),
      intervalMs: 10,
      backoffMs: [10],
      fetchImpl: fetcher,
    });

    poller.start();
    await flush();
    await vi.advanceTimersByTimeAsync(10);
    await flush();
    await vi.advanceTimersByTimeAsync(10);
    await flush();

    expect(errors.map((error) => [error.kind, error.status, error.message])).toEqual([
      ['http', 503, 'Manifest request failed (HTTP 503)'],
      ['invalid', null, 'Manifest is not valid JSON'],
      ['invalid', null, 'head must be a string'],
    ]);
    await vi.advanceTimersByTimeAsync(10);
    await flush();
    expect(poller.isRunning).toBe(true);
    poller.stop();
  });

  it('times out a hung request and can poll immediately after a failure', async () => {
    let calls = 0;
    const fetcher = vi.fn<typeof fetch>((_url, init) => {
      calls += 1;
      if (calls === 1) {
        return new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')));
        });
      }
      return Promise.resolve(jsonResponse({ head: 'ok', sequence: 2 }));
    });
    const errors: string[] = [];
    const data: string[] = [];
    const poller = new ManifestPoller<TestManifest>({
      manifestUrl: 'http://127.0.0.1:7400/manifest.json',
      parse: (raw) => raw as TestManifest,
      onData: (value) => data.push(value.head),
      onFailure: (error) => errors.push(error.kind),
      intervalMs: 5000,
      requestTimeoutMs: 30,
      backoffMs: [4000],
      fetchImpl: fetcher,
    });

    poller.start();
    await vi.advanceTimersByTimeAsync(30);
    await flush();
    expect(errors).toEqual(['timeout']);
    expect(data).toEqual([]);

    poller.pollNow();
    await flush();
    expect(data).toEqual(['ok']);
    poller.stop();
  });

  it('stop clears scheduled work and aborts the active request', async () => {
    let aborted = false;
    const fetcher = vi.fn<typeof fetch>((_url, init) => new Promise<Response>((_resolve, reject) => {
      init?.signal?.addEventListener('abort', () => {
        aborted = true;
        reject(new DOMException('aborted', 'AbortError'));
      });
    }));
    const onFailure = vi.fn();
    const poller = new ManifestPoller<TestManifest>({
      manifestUrl: 'http://127.0.0.1:7400/manifest.json',
      parse: (raw) => raw as TestManifest,
      onData: () => undefined,
      onFailure,
      fetchImpl: fetcher,
    });

    poller.start();
    await flush();
    poller.stop();
    await flush();
    expect(aborted).toBe(true);
    expect(onFailure).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(fetcher).toHaveBeenCalledTimes(1);
  });
});
