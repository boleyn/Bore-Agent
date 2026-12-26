// Keep only PTY output in memory. A byte cursor is stable across arbitrary
// read boundaries, including when a UTF-8 character spans two worker replies.
const capacity = 512 * 1024;

export class TerminalReplay {
  private readonly buffer = Buffer.alloc(capacity);
  private total = 0;

  get cursor() { return this.total; }

  append(data: string) {
    if (!data) return;
    const chunk = Buffer.from(data, "base64");
    // The worker returns at most 64 KiB per poll.
    if (chunk.length > capacity) throw new Error("invalid_pty_frame");
    const written = chunk.copy(this.buffer, this.total % capacity);
    if (written < chunk.length) chunk.copy(this.buffer, 0, written);
    this.total += chunk.length;
  }

  since(cursor: number) {
    const oldest = Math.max(0, this.total - capacity);
    const offset = Math.max(cursor, oldest) % capacity;
    const end = offset + Math.min(this.total - cursor, capacity);
    const data = end <= capacity
      ? this.buffer.subarray(offset, end)
      : Buffer.concat([this.buffer.subarray(offset), this.buffer.subarray(0, end - capacity)]);
    if (cursor >= oldest) return data.toString("base64");

    // On a truncated replay skip the partial first line, unless a very
    // long line would discard most of the available history.
    const newline = data.indexOf(10);
    let start = newline >= 0 && newline < capacity / 2 ? newline + 1 : 0;
    while (start < data.length && (data[start] & 0xc0) === 0x80) start++;
    return data.toString("base64", start);
  }
}
