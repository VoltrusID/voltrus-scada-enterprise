#!/usr/bin/env python3
"""Modbus TCP simulator for the two-host test: 127.0.0.1:15020, unit 1, holding
and input registers; registers 0-1 hold a float32 (big endian) that changes
every second. Standard library only."""
import asyncio
import math
import struct
import time


def regs(addr, qty):
    v = 20.0 + 5.0 * math.sin(time.time() / 10.0)
    words = list(struct.unpack(">HH", struct.pack(">f", v)))
    out = []
    for a in range(addr, addr + qty):
        out.append(words[a] if a < 2 else 0)
    return out


async def handle(reader, writer):
    try:
        while True:
            head = await reader.readexactly(7)
            tid, pid, length, unit = struct.unpack(">HHHB", head)
            pdu = await reader.readexactly(length - 1)
            fc = pdu[0]
            if fc in (3, 4):
                addr, qty = struct.unpack(">HH", pdu[1:5])
                body = bytes([fc, qty * 2]) + b"".join(struct.pack(">H", r) for r in regs(addr, qty))
            else:
                body = bytes([fc | 0x80, 1])
            writer.write(struct.pack(">HHHB", tid, pid, len(body) + 1, unit) + body)
            await writer.drain()
    except (asyncio.IncompleteReadError, ConnectionError):
        pass
    finally:
        writer.close()


async def main():
    server = await asyncio.start_server(handle, "127.0.0.1", 15020)
    async with server:
        await server.serve_forever()


asyncio.run(main())
