import SwiftUI

extension ToolPart {
    /// The whole command a call ran, which its row may have cut short.
    var command: String? {
        tool.kind == "execute" ? tool.title.trimmingCharacters(in: .whitespacesAndNewlines) : nil
    }

    /// A row holds one line of a command, so the whole of it is worth opening while it runs or when the row
    /// shortened it.
    var opens: Bool {
        diff != nil || output != nil || failure != nil
            || command.map { tool.running || $0 != tool.row.target } ?? false
    }
}

/// What an opened call did: its change, what it printed, or why it failed. It is read from the host when the row opens
/// and again as a running call goes on.
struct ToolDetailView: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let part: ToolPart
    let command: String?
    let group: String
    @State private var detail: ToolDetail?
    @State private var problem: String?

    var body: some View {
        let waiting =
            detail != nil
            ? nil : problem.map { String(localized: "Could not load it: \($0)") } ?? String(localized: "Loading…")
        Group {
            if part.diff != nil {
                DiffBody(
                    lines: detail?.diff?.lines ?? [], fold: "\(group)/\(part.id)/diff",
                    waiting: detail?.diff != nil ? nil : waiting, folds: context.folds)
            } else if command != nil || part.output != nil {
                Terminal(
                    part: part, command: command.flatMap { $0 != part.tool.row.target ? $0 : nil }, group: group,
                    output: detail?.output, waiting: part.output != nil ? waiting : nil)
            } else {
                Text(part.failure ?? "").font(Theme.mono(11)).lineSpacing(17 - 11 * 1.32).foregroundStyle(
                    palette.danger
                )
                .textSelection(.enabled)
            }
        }
        .task(id: "\(part.tool.toolCallId)|\(part.tool.running)|\(part.output?.lines ?? -1)") {
            guard let read = context.toolDetail else {
                problem = String(localized: "the host is not here to send it")
                return
            }
            do {
                detail = try await read(part.tool.toolCallId, !part.tool.running)
            } catch {
                problem = Sikemux.problem(error)
            }
        }
    }
}

/// What a command printed: its exit code and size, then its last lines, the rest a tap away.
private struct Terminal: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let part: ToolPart
    /// The whole command, when its line had to cut it short.
    let command: String?
    let group: String
    let output: ToolOutput?
    /// Stands in for the output until the host has sent it.
    let waiting: String?

    /// Lines of what a command printed shown before "Show all": its last ones, as on the Mac.
    private static let tailLines = 8

    var body: some View {
        let text = Self.trimmed(output?.text ?? "")
        let lines = text.isEmpty ? [] : text.components(separatedBy: "\n")
        let folds = lines.count > Self.tailLines
        let whole = context.folds.isOpen("\(group)/\(part.id)/whole", false)
        let shown = folds && !whole ? lines.suffix(Self.tailLines).joined(separator: "\n") : text
        let exit =
            part.tool.status == .failed
            ? (part.output?.exitCode.map { String(localized: "exit \($0)") } ?? String(localized: "failed")) : nil
        VStack(alignment: .leading, spacing: 0) {
            if let command {
                HStack(alignment: .top, spacing: 7) {
                    Text("$").font(Theme.mono(11.5)).foregroundStyle(palette.toolRun).padding(.vertical, 4)
                    Text(command).font(Theme.mono(11.5)).lineSpacing(17 - 11.5 * 1.32).foregroundStyle(palette.ink)
                        .textSelection(.enabled)
                        .padding(.vertical, 4).frame(maxWidth: .infinity, alignment: .leading)
                    CopyButton(value: command, label: String(localized: "command"), size: 12)
                }
                .padding(.leading, 12)
                .padding(.trailing, 3)
                .padding(.vertical, 3)
                .background(palette.sunken, in: RoundedRectangle(cornerRadius: 8))
                .padding(.bottom, 4)
            }
            if exit != nil || !lines.isEmpty {
                HStack(spacing: 10) {
                    if let exit {
                        Text(exit).font(Theme.mono(11)).foregroundStyle(palette.danger.mixed(with: palette.ink, 0.7))
                            .padding(.horizontal, 7).padding(.vertical, 1)
                            .background(palette.danger.opacity(0.12), in: Capsule())
                    }
                    if !lines.isEmpty {
                        Text(lines.count == 1 ? LocalizedStringKey("1 line") : "\(lines.count) lines").font(
                            Theme.ui(12)
                        )
                        .foregroundStyle(palette.inkFaint)
                    }
                    Spacer(minLength: 0)
                    if folds {
                        Button {
                            context.folds.set("\(group)/\(part.id)/whole", !whole)
                        } label: {
                            HStack(spacing: 5) {
                                IconView(icon: Icons.chevron, size: 9).foregroundStyle(palette.inkDim)
                                    .rotationEffect(.degrees(whole ? 90 : 0))
                                Text(whole ? "Show less" : "Show all").font(Theme.ui(12)).foregroundStyle(
                                    palette.inkDim)
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                    if !shown.isEmpty {
                        CopyButton(value: text, label: String(localized: "output"), size: 12)
                    }
                }
                .frame(height: 28)
            }
            if let image = output?.image, let picture = DataPicture(base64: image.data) {
                Button {
                    context.showImage(picture.image, String(localized: "attachment"))
                } label: {
                    Image(uiImage: picture.image).resizable().scaledToFit().frame(maxWidth: .infinity)
                        .background(palette.sunken)
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                }
                .buttonStyle(.plain)
                .padding(.top, 4)
                .accessibilityLabel("Picture the call returned, open")
            }
            if !shown.isEmpty {
                Group {
                    if whole {
                        ScrollView([.vertical, .horizontal], showsIndicators: false) {
                            printed(shown).textSelection(.enabled)
                        }
                        .frame(maxHeight: 320)
                    } else {
                        ScrollView(.horizontal, showsIndicators: false) {
                            printed(shown)
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(palette.sunken)
                .clipShape(RoundedRectangle(cornerRadius: 8))
            } else if let waiting {
                note(waiting)
            } else if part.output != nil, output?.image == nil {
                note(String(localized: "No output"))
            }
            if (output?.cut ?? part.output?.cut) == true, !folds || whole {
                note(String(localized: "The rest of the output was not kept"))
            }
        }
    }

    private static func trimmed(_ text: String) -> String {
        var text = Substring(text)
        while text.last == "\n" { text.removeLast() }
        return String(text)
    }

    private func printed(_ text: String) -> some View {
        Text(text)
            .font(Theme.mono(11.5))
            .lineSpacing(19.5 - 11.5 * 1.32)
            .foregroundStyle(palette.secondary)
            .fixedSize()
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(Theme.ui(10.5))
            .foregroundStyle(palette.inkFaint)
            .padding(.top, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}
