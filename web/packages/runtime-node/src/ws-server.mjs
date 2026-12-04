// Minimal RFC 6455 WebSocket server (text frames only).
//
// Why hand-rolled: the point of the Node runtime is to ship the SDK host with
// zero native binaries *and* zero runtime dependencies. `ws` is a native-free
// dependency in practice, but it is still a dependency the SDK consumer would
// have to resolve; 150 lines here keeps `@flowy-agent-store/runtime-node`
// installable with `npm i` and nothing else.

import { createHash } from "node:crypto";
import { EventEmitter } from "node:events";

const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

export class WsConnection extends EventEmitter {
  constructor(socket) {
    super();
    this.socket = socket;
    this.closed = false;
    this._buffer = Buffer.alloc(0);
    socket.on("data", (chunk) => this._onData(chunk));
    socket.on("close", () => this._finish());
    socket.on("error", () => this._finish());
  }

  _finish() {
    if (this.closed) return;
    this.closed = true;
    this.emit("close");
  }

  _onData(chunk) {
    this._buffer = Buffer.concat([this._buffer, chunk]);
    for (;;) {
      const frame = decodeFrame(this._buffer);
      if (!frame) return;
      this._buffer = this._buffer.subarray(frame.consumed);
      if (frame.opcode === 0x8) {
        this.close();
        return;
      }
      if (frame.opcode === 0x9) {
        this._write(encodeFrame(0xa, frame.payload));
        continue;
      }
      if (frame.opcode === 0xa) continue;
      if (frame.opcode === 0x1 || frame.opcode === 0x2) {
        this.emit("message", frame.payload.toString("utf8"));
      }
    }
  }

  send(text) {
    if (this.closed) return;
    this._write(encodeFrame(0x1, Buffer.from(text, "utf8")));
  }

  close() {
    if (this.closed) return;
    try {
      this._write(encodeFrame(0x8, Buffer.alloc(0)));
    } catch {
      // socket already gone
    }
    try {
      this.socket.end();
    } catch {
      // ignore
    }
    this._finish();
  }

  _write(buf) {
    if (this.socket.destroyed) return;
    this.socket.write(buf);
  }
}

/** Attach a WebSocket endpoint at `path` on an existing http.Server. */
export function attachWebSocket(server, path, onConnection) {
  server.on("upgrade", (req, socket) => {
    const url = new URL(req.url ?? "/", "http://localhost");
    if (url.pathname !== path) {
      socket.write("HTTP/1.1 404 Not Found\r\n\r\n");
      socket.destroy();
      return;
    }
    const key = req.headers["sec-websocket-key"];
    if (typeof key !== "string") {
      socket.write("HTTP/1.1 400 Bad Request\r\n\r\n");
      socket.destroy();
      return;
    }
    const accept = createHash("sha1").update(key + GUID).digest("base64");
    socket.write(
      [
        "HTTP/1.1 101 Switching Protocols",
        "Upgrade: websocket",
        "Connection: Upgrade",
        `Sec-WebSocket-Accept: ${accept}`,
        "\r\n",
      ].join("\r\n"),
    );
    socket.setNoDelay(true);
    onConnection(new WsConnection(socket), req);
  });
}

function decodeFrame(buf) {
  if (buf.length < 2) return null;
  const b0 = buf[0];
  const b1 = buf[1];
  const opcode = b0 & 0x0f;
  const masked = (b1 & 0x80) !== 0;
  let length = b1 & 0x7f;
  let offset = 2;
  if (length === 126) {
    if (buf.length < offset + 2) return null;
    length = buf.readUInt16BE(offset);
    offset += 2;
  } else if (length === 127) {
    if (buf.length < offset + 8) return null;
    const big = buf.readBigUInt64BE(offset);
    if (big > BigInt(Number.MAX_SAFE_INTEGER)) throw new Error("frame too large");
    length = Number(big);
    offset += 8;
  }
  const maskKey = masked ? buf.subarray(offset, offset + 4) : null;
  if (masked) offset += 4;
  if (buf.length < offset + length) return null;
  const payload = Buffer.from(buf.subarray(offset, offset + length));
  if (maskKey) {
    for (let i = 0; i < payload.length; i += 1) payload[i] ^= maskKey[i & 3];
  }
  return { opcode, payload, consumed: offset + length };
}

function encodeFrame(opcode, payload) {
  const len = payload.length;
  let header;
  if (len < 126) {
    header = Buffer.alloc(2);
    header[1] = len;
  } else if (len < 65536) {
    header = Buffer.alloc(4);
    header[1] = 126;
    header.writeUInt16BE(len, 2);
  } else {
    header = Buffer.alloc(10);
    header[1] = 127;
    header.writeBigUInt64BE(BigInt(len), 2);
  }
  header[0] = 0x80 | opcode;
  return Buffer.concat([header, payload]);
}
