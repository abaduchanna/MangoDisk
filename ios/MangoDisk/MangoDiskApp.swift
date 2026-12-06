// MangoDisk for iPhone / iPad.
// iOS sandboxes every app, so (unlike Android/desktop) other apps' files and
// caches are off-limits. What a cleaner CAN do on iOS, and what this does:
// storage overview, photo-library cleanup (large videos, screenshots, exact
// duplicates; deletions go to Recently Deleted after the system prompt),
// its own cache, and a local history. Everything stays on the device.
import SwiftUI
import Photos

@main
struct MangoDiskApp: App {
    var body: some Scene {
        WindowGroup { RootView() }
    }
}

let mango = Color(red: 1.0, green: 0.62, blue: 0.11)

struct Item: Identifiable {
    let id: String
    let asset: PHAsset
    let size: Int64
}

func fmt(_ b: Int64) -> String { ByteCountFormatter.string(fromByteCount: b, countStyle: .file) }

func dirSize(_ url: URL) -> Int64 {
    guard let e = FileManager.default.enumerator(at: url, includingPropertiesForKeys: [.fileSizeKey]) else { return 0 }
    var total: Int64 = 0
    for case let f as URL in e {
        total += Int64((try? f.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0)
    }
    return total
}

@MainActor
final class Store: ObservableObject {
    @Published var total: Int64 = 0
    @Published var free: Int64 = 0
    @Published var cacheBytes: Int64 = 0
    @Published var auth = PHPhotoLibrary.authorizationStatus(for: .readWrite)
    @Published var scanning = false
    @Published var scanned = false
    @Published var videos: [Item] = []
    @Published var screenshots: [Item] = []
    @Published var dupeGroups: [[Item]] = []
    @Published var history: [String] = UserDefaults.standard.stringArray(forKey: "history") ?? []

    var cachesURL: URL { FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0] }
    var dupeExtras: [Item] { dupeGroups.flatMap { $0.dropFirst() } } // oldest copy kept

    func refreshStorage() {
        let u = URL(fileURLWithPath: NSHomeDirectory())
        if let v = try? u.resourceValues(forKeys: [.volumeTotalCapacityKey, .volumeAvailableCapacityForImportantUsageKey]) {
            total = Int64(v.volumeTotalCapacity ?? 0)
            free = v.volumeAvailableCapacityForImportantUsage ?? 0
        }
        cacheBytes = dirSize(FileManager.default.temporaryDirectory) + dirSize(cachesURL)
    }

    func clearCache() {
        let fm = FileManager.default
        let before = cacheBytes
        for dir in [fm.temporaryDirectory, cachesURL] {
            for f in (try? fm.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil)) ?? [] {
                try? fm.removeItem(at: f)
            }
        }
        refreshStorage()
        log("Cleared app cache (\(fmt(max(0, before - cacheBytes))))")
    }

    func scan() async {
        if auth != .authorized && auth != .limited {
            auth = await PHPhotoLibrary.requestAuthorization(for: .readWrite)
        }
        guard auth == .authorized || auth == .limited else { return }
        scanning = true
        let r = await Task.detached(priority: .userInitiated) { () -> ([Item], [Item], [[Item]]) in
            let all = PHAsset.fetchAssets(with: nil)
            var vids: [Item] = [], shots: [Item] = []
            var groups: [String: [Item]] = [:]
            all.enumerateObjects { a, _, _ in
                let n = PHAssetResource.assetResources(for: a).first?.value(forKey: "fileSize") as? NSNumber
                let size = n?.int64Value ?? 0
                let it = Item(id: a.localIdentifier, asset: a, size: size)
                if a.mediaType == .video { vids.append(it) }
                if a.mediaSubtypes.contains(.photoScreenshot) { shots.append(it) }
                if size > 0 {
                    groups["\(a.mediaType.rawValue)-\(a.pixelWidth)x\(a.pixelHeight)-\(size)", default: []].append(it)
                }
            }
            vids.sort { $0.size > $1.size }
            shots.sort { $0.size > $1.size }
            func oldestFirst(_ g: [Item]) -> [Item] {
                g.sorted { (x: Item, y: Item) -> Bool in
                    let dx: Date = x.asset.creationDate ?? Date.distantPast
                    let dy: Date = y.asset.creationDate ?? Date.distantPast
                    return dx < dy
                }
            }
            func wasted(_ g: [Item]) -> Int64 { g[0].size * Int64(g.count - 1) }
            var dupes: [[Item]] = []
            for g in groups.values where g.count > 1 { dupes.append(oldestFirst(g)) }
            dupes.sort { (a: [Item], b: [Item]) -> Bool in wasted(a) > wasted(b) }
            return (Array(vids.prefix(300)), shots, dupes)
        }.value
        videos = r.0
        screenshots = r.1
        dupeGroups = r.2
        scanning = false
        scanned = true
        refreshStorage()
    }

    func delete(_ items: [Item], what: String) async {
        guard !items.isEmpty else { return }
        let assets = items.map { $0.asset } as NSArray
        let bytes = items.reduce(0) { $0 + $1.size }
        do {
            try await PHPhotoLibrary.shared().performChanges {
                PHAssetChangeRequest.deleteAssets(assets)
            }
            log("Deleted \(items.count) \(what) (\(fmt(bytes))) → Recently Deleted")
            await scan()
        } catch {
            // user tapped "Don't Allow" in the system prompt: nothing changed
        }
    }

    private func log(_ s: String) {
        let stamp = Date().formatted(date: .abbreviated, time: .shortened)
        history.insert("\(stamp) · \(s)", at: 0)
        history = Array(history.prefix(200))
        UserDefaults.standard.set(history, forKey: "history")
    }

    func clearHistory() {
        history = []
        UserDefaults.standard.removeObject(forKey: "history")
    }
}

// MARK: - Views (iOS grouped inset lists, system type, SF Symbols)

struct RootView: View {
    @StateObject private var s = Store()

    var body: some View {
        NavigationStack {
            List {
                Section {
                    VStack(alignment: .leading, spacing: 10) {
                        HStack(alignment: .firstTextBaseline) {
                            Text(fmt(s.total - s.free)).font(.title2.bold()).monospacedDigit()
                            Text("of \(fmt(s.total)) used").foregroundStyle(.secondary)
                        }
                        ProgressView(value: s.total > 0 ? Double(s.total - s.free) / Double(s.total) : 0)
                            .tint(mango)
                        Text("\(fmt(s.free)) available").font(.footnote).foregroundStyle(.secondary)
                    }
                    .padding(.vertical, 4)
                } header: {
                    Text("Storage")
                }

                Section {
                    if s.scanning {
                        HStack { ProgressView(); Text("Scanning photo library…").foregroundStyle(.secondary) }
                    } else {
                        Button {
                            Task { await s.scan() }
                        } label: {
                            Label(s.scanned ? "Scan again" : "Scan photo library", systemImage: "sparkle.magnifyingglass")
                        }
                    }
                    if s.scanned {
                        NavigationLink {
                            PickList(title: "Large videos", items: s.videos, preselect: false) { await s.delete($0, what: "videos") }
                        } label: {
                            row("Large videos", "video", s.videos.count, s.videos.reduce(0) { $0 + $1.size })
                        }
                        NavigationLink {
                            PickList(title: "Screenshots", items: s.screenshots, preselect: true) { await s.delete($0, what: "screenshots") }
                        } label: {
                            row("Screenshots", "camera.viewfinder", s.screenshots.count, s.screenshots.reduce(0) { $0 + $1.size })
                        }
                        NavigationLink {
                            PickList(title: "Duplicates", items: s.dupeExtras, preselect: true) { await s.delete($0, what: "duplicate copies") }
                        } label: {
                            row("Duplicate copies", "square.on.square", s.dupeExtras.count, s.dupeExtras.reduce(0) { $0 + $1.size })
                        }
                    }
                } header: {
                    Text("Photo library cleanup")
                } footer: {
                    Text(s.auth == .denied || s.auth == .restricted
                         ? "Photo access is off. Turn it on in Settings › MangoDisk › Photos."
                         : "Duplicates are exact copies (same size and dimensions); the oldest copy is always kept. Deleted items go to Recently Deleted for 30 days.")
                }

                Section {
                    HStack {
                        Label("App cache", systemImage: "internaldrive")
                        Spacer()
                        Text(fmt(s.cacheBytes)).foregroundStyle(.secondary).monospacedDigit()
                    }
                    Button("Clear MangoDisk cache") { s.clearCache() }
                } footer: {
                    Text("iOS does not let any app clean other apps' caches. To free space used by an app, use Settings › General › iPhone Storage › Offload App.")
                }

                Section {
                    if s.history.isEmpty {
                        Text("Nothing cleaned yet").foregroundStyle(.secondary)
                    } else {
                        ForEach(s.history, id: \.self) { Text($0).font(.footnote) }
                        Button("Clear history", role: .destructive) { s.clearHistory() }
                    }
                } header: {
                    Text("History")
                }
            }
            .listStyle(.insetGrouped)
            .navigationTitle("MangoDisk")
            .refreshable { s.refreshStorage() }
        }
        .tint(mango)
        .onAppear { s.refreshStorage() }
    }

    private func row(_ title: String, _ icon: String, _ count: Int, _ bytes: Int64) -> some View {
        HStack {
            Label(title, systemImage: icon)
            Spacer()
            VStack(alignment: .trailing) {
                Text(fmt(bytes)).monospacedDigit()
                Text("\(count) items").font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}

struct PickList: View {
    let title: String
    let items: [Item]
    let preselect: Bool
    let onDelete: ([Item]) async -> Void
    @State private var sel: Set<String> = []
    @State private var didInit = false

    private var chosen: [Item] { items.filter { sel.contains($0.id) } }

    var body: some View {
        List(items) { it in
            Button {
                if sel.contains(it.id) { sel.remove(it.id) } else { sel.insert(it.id) }
            } label: {
                HStack(spacing: 12) {
                    Thumb(asset: it.asset)
                        .frame(width: 56, height: 56)
                        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                    VStack(alignment: .leading, spacing: 2) {
                        Text(it.asset.creationDate?.formatted(date: .abbreviated, time: .shortened) ?? "Unknown date")
                            .font(.subheadline)
                        Text(fmt(it.size)).font(.footnote).foregroundStyle(.secondary).monospacedDigit()
                    }
                    Spacer()
                    Image(systemName: sel.contains(it.id) ? "checkmark.circle.fill" : "circle")
                        .font(.title3)
                        .foregroundStyle(sel.contains(it.id) ? mango : Color.secondary)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        }
        .overlay { if items.isEmpty { Text("Nothing here").foregroundStyle(.secondary) } }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .navigationBarTrailing) {
                Button(sel.count == items.count && !items.isEmpty ? "Select None" : "Select All") {
                    sel = sel.count == items.count ? [] : Set(items.map { $0.id })
                }
                .disabled(items.isEmpty)
            }
            ToolbarItem(placement: .bottomBar) {
                Button(role: .destructive) {
                    let c = chosen
                    Task { await onDelete(c); sel = [] }
                } label: {
                    Text(sel.isEmpty ? "Select items to delete"
                         : "Delete \(sel.count) · \(fmt(chosen.reduce(0) { $0 + $1.size }))")
                        .bold()
                }
                .disabled(sel.isEmpty)
            }
        }
        .onAppear {
            if !didInit { didInit = true; if preselect { sel = Set(items.map { $0.id }) } }
        }
    }
}

struct Thumb: View {
    let asset: PHAsset
    @State private var img: UIImage?

    var body: some View {
        ZStack {
            Color.secondary.opacity(0.15)
            if let img = img {
                Image(uiImage: img).resizable().scaledToFill()
            }
        }
        .task(id: asset.localIdentifier) { img = await load() }
    }

    private func load() async -> UIImage? {
        await withCheckedContinuation { c in
            let o = PHImageRequestOptions()
            o.deliveryMode = .highQualityFormat // exactly one callback
            o.isNetworkAccessAllowed = true
            o.resizeMode = .fast
            PHImageManager.default().requestImage(for: asset, targetSize: CGSize(width: 120, height: 120),
                                                  contentMode: .aspectFill, options: o) { im, _ in
                c.resume(returning: im)
            }
        }
    }
}
