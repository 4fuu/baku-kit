import { describe, expect, it } from 'vitest';
import { LatestLoad } from '../src/latest-load';

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason?: unknown) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe('LatestLoad', () => {
  it('discards a late response even after a rollback to the same URL', async () => {
    const loads = new LatestLoad<string>();
    const abortCalls: string[] = [];
    const firstA = deferred<string>();
    const loadB = deferred<string>();
    const secondA = deferred<string>();
    let call = 0;

    const run = (url: string): ReturnType<LatestLoad<string>['start']> =>
      loads.start(
        url,
        (_requestedUrl, signal, onProgress) => {
          signal.addEventListener('abort', () => abortCalls.push(url));
          onProgress(0.25);
          const pending = [firstA, loadB, secondA][call];
          call += 1;
          return pending?.promise ?? Promise.reject(new Error('unexpected call'));
        },
      );

    const first = run('assets/chair-a.glb');
    const second = run('assets/chair-b.glb');
    loadB.resolve('scene-b');
    const secondOutcome = await second;
    expect(secondOutcome).toMatchObject({ status: 'loaded', url: 'assets/chair-b.glb', value: 'scene-b' });

    // Roll back to the original URL while the original request is still slow.
    const third = run('assets/chair-a.glb');
    secondA.resolve('scene-a-fresh');
    const thirdOutcome = await third;
    expect(thirdOutcome).toMatchObject({ status: 'loaded', url: 'assets/chair-a.glb', value: 'scene-a-fresh' });

    // The very first request finally settles with the same URL as the rollback.
    firstA.resolve('scene-a-from-the-late-request');
    const firstOutcome = await first;
    expect(firstOutcome).toEqual({
      status: 'discarded',
      token: 1,
      url: 'assets/chair-a.glb',
      value: 'scene-a-from-the-late-request',
    });
    expect(abortCalls).toEqual(['assets/chair-a.glb']);
  });

  it('discards a superseded load even when the loader ignores the abort signal', async () => {
    const loads = new LatestLoad<string>();
    const slow = deferred<string>();
    const fast = deferred<string>();

    const first = loads.start('asset.glb', () => slow.promise);
    const second = loads.start('asset.glb', () => fast.promise);
    fast.resolve('new');
    slow.resolve('old');

    expect(await second).toMatchObject({ status: 'loaded', value: 'new' });
    expect(await first).toEqual({ status: 'discarded', token: 1, url: 'asset.glb', value: 'old' });
  });

  it('never forwards errors or progress from a superseded load', async () => {
    const loads = new LatestLoad<string>();
    const first = deferred<string>();
    const second = deferred<string>();
    const progressCallbacks: Array<(fraction: number | null) => void> = [];
    const receivedProgress: Array<[string, number | null]> = [];

    const firstRun = loads.start(
      'one.glb',
      (_url, _signal, onProgress) => {
        progressCallbacks.push(onProgress);
        return first.promise;
      },
      (fraction) => receivedProgress.push(['one', fraction]),
    );
    const secondRun = loads.start(
      'two.glb',
      (_url, _signal, onProgress) => {
        progressCallbacks.push(onProgress);
        return second.promise;
      },
      (fraction) => receivedProgress.push(['two', fraction]),
    );

    progressCallbacks[0]?.(0.9);
    progressCallbacks[1]?.(0.4);
    first.reject(new Error('late failure'));
    second.resolve('two-value');

    const [firstOutcome, secondOutcome] = await Promise.all([firstRun, secondRun]);
    expect(firstOutcome).toEqual({ status: 'discarded', token: 1, url: 'one.glb' });
    expect(secondOutcome).toEqual({ status: 'loaded', token: 2, url: 'two.glb', value: 'two-value' });
    expect(receivedProgress).toEqual([['two', 0.4]]);
  });

  it('reports an error only for the current request', async () => {
    const loads = new LatestLoad<string>();
    const failed = await loads.start('broken.glb', async () => {
      throw new Error('bad glb');
    });
    expect(failed.status).toBe('error');
    if (failed.status === 'error') {
      expect(failed.error.message).toBe('bad glb');
      expect(failed.token).toBe(1);
    }
  });

  it('cancel invalidates the active request', async () => {
    const loads = new LatestLoad<string>();
    const pending = deferred<string>();
    let progressCalls = 0;
    const run = loads.start(
      'a.glb',
      () => pending.promise,
      () => {
        progressCalls += 1;
      },
    );
    loads.cancel();
    pending.resolve('late');
    expect(await run).toEqual({ status: 'discarded', token: 1, url: 'a.glb', value: 'late' });
    expect(progressCalls).toBe(0);
    expect(loads.generation).toBe(2);
  });
});
