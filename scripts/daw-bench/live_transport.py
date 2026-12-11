"""Start and stop Live's transport from the bench, and hear back whether it plays and sounds, with no UI scripting.

Keystrokes into Live need macOS Accessibility and Automation consent for whatever process runs the
bench (over ssh, nobody is there to give it). Instead the generated set carries a small Max for Live
audio effect on the main track: it passes audio through untouched and listens on a UDP port, and the
OSC messages `/play` and `/stop` call `start_playing` and `stop_playing` on Live's song. It sends
back, to REPORT_PORT, `/playing 0|1` when the transport changes and `/level <peak>` (the main
track's left channel, linear) every 100 ms.

Its cost to Live is one pass-through Max device on the main track; Bloom has nothing in its place.
"""

from __future__ import annotations

import json
import socket
import struct
import xml.etree.ElementTree as ET

PORT = 19123
REPORT_PORT = 19124


def _box(id_: str, text: str, inlets: int, outlets: int, maxclass: str = "newobj") -> dict:
    return {"box": {"id": id_, "maxclass": maxclass, "text": text, "numinlets": inlets, "numoutlets": outlets,
                    "patching_rect": [20.0, 20.0 + 30.0 * int(id_.split("-")[1]), 160.0, 22.0]}}


def _line(src: str, outlet: int, dst: str, inlet: int) -> dict:
    return {"patchline": {"source": [src, outlet], "destination": [dst, inlet]}}


def amxd() -> bytes:
    """The device: `/play` and `/stop` on UDP port PORT drive Live's transport; audio passes through."""
    boxes = [
        _box("obj-1", f"udpreceive {PORT}", 1, 1),
        _box("obj-2", "route /play /stop", 1, 3),
        _box("obj-3", "call start_playing", 2, 1, "message"),
        _box("obj-4", "call stop_playing", 2, 1, "message"),
        _box("obj-5", "live.thisdevice", 1, 3),
        _box("obj-6", "path live_set", 2, 1, "message"),
        _box("obj-7", "live.path", 1, 3),
        _box("obj-8", "live.object", 2, 1),
        _box("obj-9", "plugin~", 2, 2),
        _box("obj-10", "plugout~", 2, 2),
        _box("obj-11", "peakamp~ 100", 2, 1),
        _box("obj-12", "prepend /level", 1, 1),
        _box("obj-13", "live.observer", 2, 2),
        _box("obj-14", f"udpsend 127.0.0.1 {REPORT_PORT}", 1, 0),
        _box("obj-15", "property is_playing", 2, 1, "message"),
        _box("obj-16", "prepend /playing", 1, 1),
    ]
    lines = [
        _line("obj-1", 0, "obj-2", 0),
        _line("obj-2", 0, "obj-3", 0),
        _line("obj-2", 1, "obj-4", 0),
        _line("obj-3", 0, "obj-8", 0),
        _line("obj-4", 0, "obj-8", 0),
        _line("obj-5", 0, "obj-6", 0),
        _line("obj-6", 0, "obj-7", 0),
        _line("obj-7", 0, "obj-8", 1),
        _line("obj-9", 0, "obj-10", 0),
        _line("obj-9", 1, "obj-10", 1),
        _line("obj-9", 0, "obj-11", 0),
        _line("obj-11", 0, "obj-12", 0),
        _line("obj-12", 0, "obj-14", 0),
        _line("obj-5", 0, "obj-15", 0),
        _line("obj-15", 0, "obj-13", 0),
        _line("obj-7", 0, "obj-13", 1),
        _line("obj-13", 0, "obj-16", 0),
        _line("obj-16", 0, "obj-14", 0),
    ]
    patcher = {"patcher": {
        "fileversion": 1,
        "appversion": {"major": 8, "minor": 1, "revision": 2, "architecture": "x64", "modernui": 1},
        "classnamespace": "box",
        "rect": [100.0, 100.0, 400.0, 400.0],
        "openrect": [0.0, 0.0, 0.0, 169.0],
        "devicewidth": 0.0,
        "title": "Bench Transport",
        "boxes": boxes,
        "lines": lines,
        "dependency_cache": [],
        "latency": 0,
        "is_mpe": 0,
        "oscreceiveudpport": 0,
        "oscsendudpport": 0,
    }}
    body = json.dumps(patcher, indent=1).encode() + b"\n\x00"
    return b"ampf" + struct.pack("<I", 4) + b"aaaa" + b"meta" + struct.pack("<II", 4, 0) + b"ptch" + struct.pack("<I", len(body)) + body


def device_xml(amxd_path: str, amxd_size: int) -> ET.Element:
    """A Live set's MxDeviceAudioEffect for the device at `amxd_path`, as Live 12 writes one (the caller gives it fresh ids)."""
    return ET.fromstring(f"""<MxDeviceAudioEffect Id="0">
  <LomId Value="0" />
  <LomIdView Value="0" />
  <IsExpanded Value="true" />
  <BreakoutIsExpanded Value="false" />
  <On>
    <LomId Value="0" />
    <Manual Value="true" />
    <AutomationTarget Id="0">
      <LockEnvelope Value="0" />
    </AutomationTarget>
    <MidiCCOnOffThresholds>
      <Min Value="64" />
      <Max Value="127" />
    </MidiCCOnOffThresholds>
  </On>
  <ModulationSourceCount Value="0" />
  <ParametersListWrapper LomId="0" />
  <Pointee Id="0" />
  <LastSelectedTimeableIndex Value="0" />
  <LastSelectedClipEnvelopeIndex Value="0" />
  <LastPresetRef>
    <Value />
  </LastPresetRef>
  <LockedScripts />
  <IsFolded Value="false" />
  <ShouldShowPresetName Value="true" />
  <UserName Value="" />
  <Annotation Value="" />
  <SourceContext>
    <Value />
  </SourceContext>
  <MpePitchBendUsesTuning Value="true" />
  <OverwriteProtectionNumber Value="3073" />
  <AudioOutputsListWrapper LomId="0" />
  <AudioInputsListWrapper LomId="0" />
  <MidiOutputsListWrapper LomId="0" />
  <MidiInputsListWrapper LomId="0" />
  <PatchSlot>
    <Value>
      <MxPatchRef Id="0">
        <FileRef>
          <RelativePathType Value="0" />
          <RelativePath Value="" />
          <Path Value="{amxd_path}" />
          <Type Value="2" />
          <LivePackName Value="" />
          <LivePackId Value="" />
          <OriginalFileSize Value="{amxd_size}" />
          <OriginalCrc Value="0" />
        </FileRef>
        <LastModDate Value="0" />
        <SourceContext />
        <SampleUsageHint Value="0" />
      </MxPatchRef>
    </Value>
  </PatchSlot>
  <ParameterList>
    <ParameterList />
  </ParameterList>
  <FileDropList>
    <FileDropList />
  </FileDropList>
  <IdRefList>
    <IdRefList />
  </IdRefList>
  <BlobSlot>
    <Value>
      <MxDBlob Id="2">
        <Blob />
        <HasData Value="false" />
      </MxDBlob>
    </Value>
  </BlobSlot>
  <Routables>
    <InRoutings />
    <OutRoutings />
    <MidiInRoutings />
    <MidiOutRoutings />
  </Routables>
  <MpeEnabled Value="false" />
</MxDeviceAudioEffect>""")


def _osc(address: str) -> bytes:
    raw = address.encode() + b"\x00"
    raw += b"\x00" * (-len(raw) % 4)
    return raw + b",\x00\x00\x00"


def send(address: str) -> None:
    """Send `/play` or `/stop` to the device."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.sendto(_osc(address), ("127.0.0.1", PORT))


def _parse_osc(packet: bytes) -> tuple[str, float] | None:
    """The address and first number of a one-argument OSC message, if it is one."""
    end = packet.find(b"\x00")
    if end < 0:
        return None
    address = packet[:end].decode(errors="replace")
    i = end + 1 + (-(end + 1) % 4)
    tags_end = packet.find(b"\x00", i)
    tags = packet[i:tags_end].decode(errors="replace")
    j = tags_end + 1 + (-(tags_end + 1) % 4)
    if tags == ",f" and len(packet) >= j + 4:
        return address, struct.unpack(">f", packet[j:j + 4])[0]
    if tags == ",i" and len(packet) >= j + 4:
        return address, float(struct.unpack(">i", packet[j:j + 4])[0])
    return None


class Reports:
    """What the device has said since this was opened: the last transport state and the peak level."""

    def __init__(self) -> None:
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", REPORT_PORT))
        self.sock.setblocking(False)
        self.playing = False
        self.peak = 0.0

    def drain(self) -> None:
        while True:
            try:
                packet = self.sock.recv(512)
            except BlockingIOError:
                return
            msg = _parse_osc(packet)
            if msg is None:
                continue
            if msg[0] == "/playing":
                self.playing = msg[1] != 0.0
            elif msg[0] == "/level":
                self.peak = max(self.peak, msg[1])

    def reset_peak(self) -> None:
        self.drain()
        self.peak = 0.0

    def close(self) -> None:
        self.sock.close()
