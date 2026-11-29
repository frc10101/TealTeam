// What the scripts in static/js/ share with each other through `window`, and
// the vendored libraries they call. Read only by the type check
// (`./check.sh`, see pages.json): no page loads this file, and it is kept
// out of static/ so the server does not embed it.
//
// When a script gains a function another script calls, add it here, or the
// check fails at the call with "Property ... does not exist".

/** The claims that name an offline token (tt_core::token::Holder). */
interface TtHolder {
  sub: number;
  dev: string;
  ep: number;
  iat: number;
}

/** A QR transfer being put back together (qr.js). */
interface TtAssembler {
  /** The transfer's kind, once its first code is read. */
  kind: string | null;
  reset(): void;
  progress(fresh?: boolean): any;
  add(text: string): any;
  missing(): any;
  finish(): any;
}

interface Window {
  /** draft.js: the scouting form's answers, kept as they are typed. */
  ttDraft?: { save(): void; forget(): void };
  /** link.js: the connection chip. */
  ttLink?: {
    recount(): void;
    held(n: number | string, source?: string): void;
    sending(on: boolean): void;
    check(): any;
  };
  /** outbox.js: forms held on this device. */
  ttOutbox?: { entries(): any[]; flush(): Promise<any>; exportText(): string | null };
  /** scan.js: the camera's QR reader. */
  ttScan?: {
    preload(): any;
    canStream(): boolean;
    stream(video: HTMLVideoElement, onTexts: (texts: string[]) => void): any;
    photo(file: Blob): Promise<string[]>;
  };
  /** qr.js: framing and drawing a transfer. */
  ttQr?: {
    frames(kind: string, bytes: Uint8Array): Promise<string[]>;
    Assembler: new () => TtAssembler;
    draw(text: string): any;
    cycle(container: Element, ms: number, onShow?: (index: number, count: number) => void): any;
    parse(text: string): any;
  };
  /** snapshot.js: the device's copy of the database. */
  ttSnapshot?: { bootstrap(options?: any): Promise<any>; local(): Promise<any>; DB: string; META: string };
  /** token.js, or scout-file.js in the downloaded page: the offline token. */
  ttToken?: {
    token(): string | null;
    claims(): any;
    key(): Uint8Array | null;
    holder(): TtHolder | null;
  };
  /** hmac.js: SHA-256 and HMAC where plain http has no crypto.subtle. */
  ttHmac?: {
    sha256(bytes: Uint8Array): Uint8Array;
    hmac(key: Uint8Array, message: Uint8Array): Uint8Array;
    toBase64Url(bytes: Uint8Array): string;
    fromBase64Url(text: string): Uint8Array;
    mac(key: Uint8Array, purpose: string, body: string): string;
    holds(key: Uint8Array, purpose: string, body: string, given: string): boolean;
  };
  /** sync.js: the service worker's sync, asked for by a page. */
  ttSync?: { sync(): Promise<any>; saveOutbox(): any };
  /** The QR reader carried inside the downloaded scouting page. */
  ttZxing?: { js?: string; wasm?: string };
  /** vendor/zxing. */
  ZXingWASM?: any;
  /** vendor/qrcode-generator. */
  qrcode?: any;
  /** Chromium's own reader, where it has one. */
  BarcodeDetector?: any;
}

/** The form fields the scripts reach by name, as `form.elements.match`. */
interface HTMLFormControlsCollection {
  /** The scouting form's match key, team number, and record id. */
  match?: HTMLInputElement;
  team?: HTMLInputElement;
  record_id?: HTMLInputElement;
  /** receive.js: an outbox file's text, and the codes read. */
  file?: HTMLInputElement;
  frames?: HTMLInputElement;
}

/** vendor/uplot. */
declare var uPlot: any;
