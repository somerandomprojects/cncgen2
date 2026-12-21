"""Generates the synthetic EA SNR/SNS (EA-XAS v1) streams used by tests/audio.rs.

The frames are random bytes (header fields kept within the shipped range), not game data. The .wav answer keys come from an independent decoder:
    vgmstream-cli r2168 -o mono.wav mono.sps   (and likewise for stereo)
"""
import random, struct, sys
def sps(ch, samples, seed, rate=22050):
    r = random.Random(seed)
    fmt = (1<<28)|(4<<24)|((ch-1)<<18)|rate
    hdr = bytes([0x48]) + (12).to_bytes(3,'big') + struct.pack('>II', fmt, samples)
    frames = -(-samples//128)
    payload = bytearray(r.randrange(256) for _ in range(frames*ch*0x4C))
    # Shipped streams use predictors 0-3 and shifts 0-12 only. Outside that range vgmstream
    # differs from the game: it reads unrelated coefficient-table entries for predictors 4-15 and
    # drops residual bits for shifts 13-15 ((int16)(nibble << 12) >> shift).
    for f in range(frames*ch):
        for g in range(4):
            at = f*0x4C + g*4
            payload[at] &= 0xF3
            payload[at + 2] = (payload[at + 2] & 0xF0) | (payload[at + 2] & 0x0F) % 13
    data = bytes([0x44]) + (8+len(payload)).to_bytes(3,'big') + struct.pack('>I', samples) + payload
    return hdr + data + bytes([0x45,0,0,4])
for name, args in {'mono':(1,200,1), 'stereo':(2,300,2)}.items():
    open(name+'.sps','wb').write(sps(*args))
