// What src/sw.js is given from outside itself. Read only by the type check
// (`./check.sh`, see sw.json): the worker never loads this file.

/** Filled in by `shell.rs` when it serves `/sw.js`. */
declare const __PRECACHE__: string[];
declare const __ESSENTIAL__: string[];
declare const __CLIENT__: string;

/**
 * The offline client (`tt-client`, built by deploy/build-client.sh), as
 * wasm-bindgen's no-modules output defines it once `importScripts` has run.
 * Each function is one of `tt-client/src/worker.rs`'s exports: a new one
 * there needs its line here before sw.js can call it.
 */
declare const wasm_bindgen: {
  (init: { module_or_path: any }): Promise<unknown>;
  render(path: string, query: string): Promise<any>;
  remember(bearer: string | null): Promise<boolean>;
  save(body: string): Promise<any>;
  queued(): Promise<number>;
  courier(bearer: string | null): Promise<any>;
  sync(bearer: string | null): Promise<any>;
  exportOutbox(): Promise<any>;
  streamUrl(): Promise<any>;
};
