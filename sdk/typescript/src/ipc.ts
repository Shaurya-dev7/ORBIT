import net from "node:net";
import { randomUUID } from "node:crypto";
import { errorFromApi } from "./errors.js";
import {
  type IpcEnvelope,
  type IpcMessage,
  MAX_IPC_FRAME_BYTES,
  PROTOCOL_VERSION,
} from "./types.js";

export class IpcFrameError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "IpcFrameError";
  }
}

/**
 * Encodes an `IpcEnvelope` into a length-prefixed frame (`u32` big-endian + UTF-8 JSON).
 */
export function encodeFrame(
  envelope: IpcEnvelope,
  maxBytes: number = MAX_IPC_FRAME_BYTES,
): Buffer {
  if (envelope.protocol_version !== PROTOCOL_VERSION) {
    throw new IpcFrameError(
      `unsupported protocol_version '${envelope.protocol_version}'`,
    );
  }
  const body = Buffer.from(JSON.stringify(envelope), "utf8");
  if (body.byteLength > maxBytes) {
    throw new IpcFrameError(
      `frame payload length ${body.byteLength} exceeds max allowed ${maxBytes} bytes`,
    );
  }
  const frame = Buffer.allocUnsafe(4 + body.byteLength);
  frame.writeUInt32BE(body.byteLength, 0);
  body.copy(frame, 4);
  return frame;
}

/**
 * Decodes as many complete length-prefixed `IpcEnvelope` frames as exist in `buf`,
 * returning decoded envelopes and the remaining unconsumed byte slice.
 */
export function drainFrames(
  buf: Buffer,
  maxBytes: number = MAX_IPC_FRAME_BYTES,
): { envelopes: IpcEnvelope[]; remainder: Buffer } {
  const envelopes: IpcEnvelope[] = [];
  let offset = 0;

  while (buf.byteLength - offset >= 4) {
    const len = buf.readUInt32BE(offset);
    if (len > maxBytes) {
      throw new IpcFrameError(
        `incoming frame length ${len} exceeds max allowed ${maxBytes} bytes`,
      );
    }
    if (buf.byteLength - offset - 4 < len) {
      break;
    }
    const jsonBytes = buf.subarray(offset + 4, offset + 4 + len);
    offset += 4 + len;
    const parsed = JSON.parse(jsonBytes.toString("utf8")) as IpcEnvelope;
    if (parsed.protocol_version !== PROTOCOL_VERSION) {
      throw new IpcFrameError(
        `unsupported protocol_version '${String(parsed.protocol_version)}'`,
      );
    }
    envelopes.push(parsed);
  }

  return {
    envelopes,
    remainder: offset === 0 ? buf : Buffer.from(buf.subarray(offset)),
  };
}

export function makeEnvelope(
  payload: IpcMessage,
  opts?: {
    taskId?: string;
    attemptEpoch?: number;
    correlationId?: string;
    traceparent?: string | null;
  },
): IpcEnvelope {
  const reqId = randomUUID();
  return {
    protocol_version: PROTOCOL_VERSION,
    request_id: reqId,
    correlation_id: opts?.correlationId ?? reqId,
    task_id: opts?.taskId ?? null,
    attempt_epoch: opts?.attemptEpoch ?? null,
    traceparent: opts?.traceparent ?? null,
    sent_at: new Date().toISOString(),
    payload,
  };
}

type PendingWaiter = {
  resolve: (env: IpcEnvelope) => void;
  reject: (err: Error) => void;
};

/**
 * Bidirectional framed Local IPC client over Unix Domain Sockets or Windows Named Pipes.
 */
export class OrbitIpcConnection {
  private readonly socket: net.Socket;
  private rxBuf: Buffer = Buffer.alloc(0);
  private readonly pending = new Map<string, PendingWaiter>();
  private readonly dispatchQueue: IpcEnvelope[] = [];
  private dispatchWaiter: ((env: IpcEnvelope | null) => void) | null = null;
  private closed = false;

  private constructor(socket: net.Socket) {
    this.socket = socket;
    this.socket.on("data", (chunk: Buffer) => this.onData(chunk));
    this.socket.on("error", (err: Error) => this.failAll(err));
    this.socket.on("close", () => this.failAll(new Error("IPC socket closed")));
  }

  static connect(ipcAddress: string): Promise<OrbitIpcConnection> {
    return new Promise((resolve, reject) => {
      const sock = net.createConnection({ path: ipcAddress });
      const onError = (err: Error) => {
        sock.destroy();
        reject(err);
      };
      sock.once("error", onError);
      sock.once("connect", () => {
        sock.off("error", onError);
        resolve(new OrbitIpcConnection(sock));
      });
    });
  }

  private onData(chunk: Buffer): void {
    try {
      this.rxBuf = Buffer.concat([this.rxBuf, chunk]);
      const { envelopes, remainder } = drainFrames(this.rxBuf);
      this.rxBuf = remainder;
      for (const env of envelopes) {
        const waiter = this.pending.get(env.correlation_id);
        if (waiter) {
          this.pending.delete(env.correlation_id);
          waiter.resolve(env);
          continue;
        }
        if (this.dispatchWaiter) {
          const w = this.dispatchWaiter;
          this.dispatchWaiter = null;
          w(env);
        } else {
          this.dispatchQueue.push(env);
        }
      }
    } catch (err) {
      const e = err instanceof Error ? err : new Error(String(err));
      this.failAll(e);
      this.socket.destroy(e);
    }
  }

  private failAll(err: Error): void {
    if (this.closed) return;
    this.closed = true;
    for (const waiter of this.pending.values()) {
      waiter.reject(err);
    }
    this.pending.clear();
    if (this.dispatchWaiter) {
      const w = this.dispatchWaiter;
      this.dispatchWaiter = null;
      w(null);
    }
  }

  async send(envelope: IpcEnvelope): Promise<void> {
    if (this.closed) {
      throw new Error("cannot send on closed IPC connection");
    }
    const frame = encodeFrame(envelope);
    await new Promise<void>((resolve, reject) => {
      this.socket.write(frame, (err) => {
        if (err) reject(err);
        else resolve();
      });
    });
  }

  async request(envelope: IpcEnvelope): Promise<IpcEnvelope> {
    const replyPromise = new Promise<IpcEnvelope>((resolve, reject) => {
      this.pending.set(envelope.correlation_id, { resolve, reject });
    });
    try {
      await this.send(envelope);
    } catch (err) {
      this.pending.delete(envelope.correlation_id);
      throw err;
    }
    const reply = await replyPromise;
    if (reply.payload.type === "error") {
      throw errorFromApi(reply.payload.error);
    }
    return reply;
  }

  async nextServerMessage(): Promise<IpcEnvelope | null> {
    if (this.dispatchQueue.length > 0) {
      return this.dispatchQueue.shift() ?? null;
    }
    if (this.closed) {
      return null;
    }
    return new Promise((resolve) => {
      this.dispatchWaiter = resolve;
    });
  }

  close(): void {
    this.failAll(new Error("IPC connection closed locally"));
    this.socket.end();
  }
}
