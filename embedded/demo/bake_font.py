"""Bake the thermostat's Cantarell subset into a sorted index and alpha masks."""

from pathlib import Path
from struct import Struct

from PIL import ImageFont

demo = Path(__file__).resolve().parent
source = demo.parents[1] / 'vendor/sctk-adwaita/src/title/Cantarell-Regular.ttf'
samples = {
    12: 'IRUI thermostat Room Heating Cooling Holding Target Backlight',
    14: 'Fan',
    18: '-+',
    21: '0123456789 C',
    26: '0123456789. C',
}
record = Struct('<BBBBbbBH')
index = bytearray()
masks = bytearray()
for size, sample in sorted(samples.items()):
    font = ImageFont.truetype(source, size, layout_engine=ImageFont.Layout.BASIC)
    for char in sorted(set(sample)):
        symbol = '\u2013' if char == '-' else char
        mask, (left, top) = font.getmask2(symbol, mode='L', anchor='ls')
        advance = round(font.getlength(symbol))
        index.extend(record.pack(size, ord(char), *mask.size, left, -top, advance, len(masks)))
        masks.extend(bytes(mask))

count = len(index) // record.size
(demo / 'src/cantarell.bin').write_bytes(bytes([count]) + index + masks)
