export type LoadOutcome<T> =
  | { status: 'loaded'; token: number; url: string; value: T }
  | { status: 'discarded'; token: number; url: string; value?: T }
  | { status: 'error'; token: number; url: string; error: Error };

export type Loader<T> = (
  url: string,
  signal: AbortSignal,
  onProgress: (fraction: number | null) => void,
) => Promise<T>;

function toError(value: unknown): Error {
  return value instanceof Error ? value : new Error(String(value));
}

/**
 * Runs one asset load at a time and tags every completion with its request
 * token. A token is never reused, so a response that arrives after a newer
 * selection, including after a rollback to the same URL, is discarded.
 */
export class LatestLoad<T> {
  private token = 0;
  private controller: AbortController | null = null;

  get generation(): number {
    return this.token;
  }

  async start(
    url: string,
    loader: Loader<T>,
    onProgress?: (fraction: number | null) => void,
  ): Promise<LoadOutcome<T>> {
    this.controller?.abort();
    const token = ++this.token;
    const controller = new AbortController();
    this.controller = controller;
    const isCurrent = (): boolean => token === this.token;

    try {
      const value = await loader(url, controller.signal, (fraction) => {
        if (isCurrent()) {
          onProgress?.(fraction);
        }
      });
      if (!isCurrent()) {
        return { status: 'discarded', token, url, value };
      }
      this.controller = null;
      return { status: 'loaded', token, url, value };
    } catch (reason) {
      if (!isCurrent()) {
        return { status: 'discarded', token, url };
      }
      this.controller = null;
      return { status: 'error', token, url, error: toError(reason) };
    }
  }

  cancel(): void {
    this.token += 1;
    this.controller?.abort();
    this.controller = null;
  }
}
