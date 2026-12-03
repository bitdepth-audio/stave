// Write the .DS_Store that lays out the DMG's window, without asking
// Finder (no AppleScript, no window opened):
//
//   dsstore <mounted-volume> <background, relative to the volume> <app name> <width> <height>
//
// The window is <width>×<height> points with no toolbar or sidebar, icons
// 128 pt, the app at (w/4, h/2) and Applications at (3w/4, h/2), over the
// background picture. Finder finds the picture by a bookmark (`pBBk`,
// what current Finder writes) and a classic alias (`icvp`'s
// backgroundImageAlias, what older Finder reads); both are made here
// against the mounted volume, so it must be the image being built.
//
// The format is Finder's private one, as documented by the `ds_store`
// and `mac_alias` projects: a buddy-allocated file holding one B-tree
// ("DSDB") whose records are (file name, code, typed value).

import Foundation

// MARK: big-endian bytes

struct Bytes {
    var data = Data()
    mutating func u8(_ v: UInt8) { data.append(v) }
    mutating func u16(_ v: UInt16) { withUnsafeBytes(of: v.bigEndian) { data.append(contentsOf: $0) } }
    mutating func i16(_ v: Int16) { u16(UInt16(bitPattern: v)) }
    mutating func u32(_ v: UInt32) { withUnsafeBytes(of: v.bigEndian) { data.append(contentsOf: $0) } }
    mutating func u64(_ v: UInt64) { withUnsafeBytes(of: v.bigEndian) { data.append(contentsOf: $0) } }
    mutating func ascii(_ s: String) { data.append(s.data(using: .ascii)!) }
    mutating func bytes(_ d: Data) { data.append(d) }
    mutating func utf16(_ s: String) { for unit in s.utf16 { u16(unit) } }
    /// A Pascal string in a fixed field (length byte, text, zero padding).
    mutating func pascal(_ s: String, field: Int) {
        let text = Array(s.replacingOccurrences(of: ":", with: "/").utf8.prefix(field - 1))
        u8(UInt8(text.count))
        data.append(contentsOf: text)
        data.append(contentsOf: [UInt8](repeating: 0, count: field - 1 - text.count))
    }
    mutating func pad(to n: Int) { data.append(contentsOf: [UInt8](repeating: 0, count: n - data.count)) }
}

func fail(_ message: String) -> Never {
    FileHandle.standardError.write("dsstore: \(message)\n".data(using: .utf8)!)
    exit(1)
}

// MARK: the background's alias and bookmark

/// Seconds since 1904 (the classic Mac epoch).
func macTime(_ d: Date) -> Double { d.timeIntervalSince1970 + 2_082_844_800 }

func attrs(_ path: String) -> [FileAttributeKey: Any] {
    do { return try FileManager.default.attributesOfItem(atPath: path) } catch { fail("\(path): \(error)") }
}

func inode(_ path: String) -> UInt32 {
    guard let n = attrs(path)[.systemFileNumber] as? NSNumber else { fail("\(path): no file number") }
    return n.uint32Value
}

/// A version-2 alias record for `file` on the volume mounted at `volume`
/// (HFS+, where file numbers are catalog node ids).
func alias(volume: String, file relative: String) -> Data {
    let path = (volume as NSString).appendingPathComponent(relative)
    let parent = (path as NSString).deletingLastPathComponent
    let name = (path as NSString).lastPathComponent
    let folderName = (parent as NSString).lastPathComponent
    let keys: Set<URLResourceKey> = [.volumeNameKey, .volumeCreationDateKey]
    guard let vol = try? URL(fileURLWithPath: volume).resourceValues(forKeys: keys), let volName = vol.volumeName, let volDate = vol.volumeCreationDate else { fail("\(volume): not a mounted volume") }
    guard let created = attrs(path)[.creationDate] as? Date else { fail("\(path): no creation date") }

    // The folders from the file's up to (not including) the volume root.
    var cnids: [UInt32] = []
    var dir = parent
    while dir != volume && dir.count > volume.count {
        cnids.append(inode(dir))
        dir = (dir as NSString).deletingLastPathComponent
    }

    var b = Bytes()
    b.u32(0)  // application-specific
    b.u16(0)  // length, filled in below
    b.u16(2)  // version
    b.u16(0)  // kind: file
    b.pascal(volName, field: 28)
    b.u32(UInt32(macTime(volDate)))
    b.ascii("H+")
    b.u16(5)  // disk type: ejectable
    b.u32(inode(parent))
    b.pascal(name, field: 64)
    b.u32(inode(path))
    b.u32(UInt32(macTime(created)))
    b.u32(0); b.u32(0)  // creator, type
    b.i16(-1); b.i16(-1)  // levels from, to
    b.u32(0)  // volume attributes
    b.u16(0)  // file system id
    b.data.append(contentsOf: [UInt8](repeating: 0, count: 10))

    func tag(_ t: Int16, _ payload: Data) {
        b.i16(t)
        b.u16(UInt16(payload.count))
        b.bytes(payload)
        if payload.count & 1 == 1 { b.u8(0) }
    }
    tag(0, folderName.data(using: .utf8)!)
    var dates = Bytes(); dates.u64(UInt64(macTime(volDate) * 65536))
    tag(16, dates.data)
    dates = Bytes(); dates.u64(UInt64(macTime(created) * 65536))
    tag(17, dates.data)
    var path1 = Bytes(); for c in cnids { path1.u32(c) }
    tag(1, path1.data)
    tag(2, ([volName] + relative.split(separator: "/").map(String.init)).joined(separator: ":").data(using: .utf8)!)
    for (t, s) in [(Int16(14), name), (Int16(15), volName)] {
        var u = Bytes(); u.u16(UInt16(s.utf16.count)); u.utf16(s)
        tag(t, u.data)
    }
    tag(18, ("/" + relative).data(using: .utf8)!)
    tag(19, volume.data(using: .utf8)!)
    b.i16(-1); b.u16(0)
    let length = UInt16(b.data.count)
    b.data[4] = UInt8(length >> 8)
    b.data[5] = UInt8(length & 0xff)
    return b.data
}

func plist(_ dict: [String: Any]) -> Data {
    do { return try PropertyListSerialization.data(fromPropertyList: dict, format: .binary, options: 0) } catch { fail("plist: \(error)") }
}

// MARK: records

enum Value {
    case blob(Data), long(UInt32), type(String)
}

struct Record {
    let name: String
    let code: String
    let value: Value

    func write(_ b: inout Bytes) {
        b.u32(UInt32(name.utf16.count))
        b.utf16(name)
        b.ascii(code)
        switch value {
        case .blob(let d): b.ascii("blob"); b.u32(UInt32(d.count)); b.bytes(d)
        case .long(let v): b.ascii("long"); b.u32(v)
        case .type(let t): b.ascii("type"); b.ascii(t)
        }
    }
}

func iloc(_ x: Int, _ y: Int) -> Value {
    var b = Bytes()
    b.u32(UInt32(x)); b.u32(UInt32(y))
    b.data.append(contentsOf: [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00])
    return .blob(b.data)
}

// MARK: the file

/// One leaf node holding every record, in a buddy-allocated file:
/// the header (allocator offset 0, 32 bytes), the DSDB block (32 at 32),
/// the allocator's root block (2048 at 2048) and the leaf (4096 at 4096).
func dsStore(_ records: [Record]) -> Data {
    let sorted = records.sorted { ($0.name.lowercased(), $0.code) < ($1.name.lowercased(), $1.code) }
    var leaf = Bytes()
    leaf.u32(0)  // a leaf: no child pointer
    leaf.u32(UInt32(sorted.count))
    for r in sorted { r.write(&leaf) }
    guard leaf.data.count <= 4096 else { fail("the records do not fit one node") }
    leaf.pad(to: 4096)

    var db = Bytes()
    db.u32(2)  // the root node: block 2
    db.u32(0)  // levels below the root
    db.u32(UInt32(sorted.count))
    db.u32(1)  // nodes
    db.u32(0x1000)  // page size
    db.pad(to: 32)

    // Block addresses are offset | log2(size).
    var root = Bytes()
    root.u32(3); root.u32(0)
    for address: UInt32 in [0x800 | 11, 0x20 | 5, 0x1000 | 12] { root.u32(address) }
    for _ in 3..<256 { root.u32(0) }
    root.u32(1)  // table of contents: DSDB is block 1
    root.u8(4); root.ascii("DSDB"); root.u32(1)
    // The free lists, by log2 size: everything not used up to 2^31.
    let used: Set<UInt32> = [0, 0x20, 0x800, 0x1000]
    for k in 0..<32 {
        var free: [UInt32] = []
        let size = UInt32(1) << UInt32(k)
        if k >= 6 && k <= 30 && !used.contains(size) {
            free.append(size)
        }
        root.u32(UInt32(free.count))
        for f in free { root.u32(f) }
    }
    root.pad(to: 2048)

    var file = Bytes()
    file.u32(1)
    file.ascii("Bud1")
    file.u32(0x800); file.u32(0x800); file.u32(0x800)
    file.data.append(contentsOf: [UInt8](repeating: 0, count: 16))
    file.bytes(db.data)  // allocator offset 32
    file.pad(to: 4 + 0x800)
    file.bytes(root.data)
    file.bytes(leaf.data)
    return file.data
}

let args = CommandLine.arguments
guard args.count == 6, let w = Int(args[4]), let h = Int(args[5]) else {
    fail("usage: dsstore <mounted-volume> <background, relative> <app name> <width> <height>")
}
let (volume, background, app) = (args[1], args[2], args[3])
let backgroundURL = URL(fileURLWithPath: (volume as NSString).appendingPathComponent(background))
guard let bookmark = try? backgroundURL.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil) else { fail("\(backgroundURL.path): no bookmark") }

let window: [String: Any] = [
    "WindowBounds": "{{200, 120}, {\(w), \(h + 28)}}",
    "ShowToolbar": false, "ShowStatusBar": false, "ShowSidebar": false, "ShowPathbar": false, "ShowTabView": false,
    "ContainerShowSidebar": false, "SidebarWidth": 0,
]
let view: [String: Any] = [
    "viewOptionsVersion": 1, "backgroundType": 2, "backgroundImageAlias": alias(volume: volume, file: background),
    "backgroundColorRed": 0.0, "backgroundColorGreen": 0.0, "backgroundColorBlue": 0.0,
    "iconSize": 128.0, "textSize": 12.0, "gridSpacing": 100.0, "gridOffsetX": 0.0, "gridOffsetY": 0.0,
    "arrangeBy": "none", "labelOnBottom": true, "showItemInfo": false, "showIconPreview": true,
]
let records = [
    Record(name: ".", code: "bwsp", value: .blob(plist(window))),
    Record(name: ".", code: "icvp", value: .blob(plist(view))),
    Record(name: ".", code: "pBBk", value: .blob(bookmark)),
    Record(name: ".", code: "vSrn", value: .long(1)),
    Record(name: ".", code: "vstl", value: .type("icnv")),
    Record(name: app, code: "Iloc", value: iloc(w / 4, h / 2)),
    Record(name: "Applications", code: "Iloc", value: iloc(w * 3 / 4, h / 2)),
]
let out = URL(fileURLWithPath: (volume as NSString).appendingPathComponent(".DS_Store"))
do { try dsStore(records).write(to: out) } catch { fail("\(out.path): \(error)") }
