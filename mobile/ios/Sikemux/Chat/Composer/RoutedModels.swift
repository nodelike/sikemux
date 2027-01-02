import Foundation

/// The models of a chat a connected provider pays for, as the Mac's picker lists them.
enum RoutedModels {
    private static let routePrefix = "sikemux-"
    /// Agents that name a connected provider's models with the provider in front.
    private static let prefixedAgents: Set<String> = ["opencode", "pi", "omp"]

    /// The agent's own models, without the connected providers' it also names.
    static func own(_ picker: ConfigPicker) -> ConfigPicker {
        var picker = picker
        picker.choices.removeAll { $0.value.hasPrefix(routePrefix) }
        return picker
    }

    /// The provider's models as it lists them now, else those the chat saved, and always the one the chat is on.
    static func paid(_ picker: ConfigPicker, agent: String, paidBy: String, route: ModelRoute?) -> ConfigPicker {
        let prefix = prefix(paidBy)
        let prefixed =
            prefixedAgents.contains(agent) || picker.current.hasPrefix(prefix)
            || picker.choices.contains { $0.value.hasPrefix(prefix) }
        let listed = prefixed ? picker.choices.filter { $0.value.hasPrefix(prefix) } : picker.choices
        var offered = listed
        if let route, !route.models.isEmpty {
            offered = route.models.map { model in
                let saved = listed.first { same($0.value, model, prefix) }
                let facts = route.facts(of: model)
                return ConfigChoice(
                    value: saved?.value ?? (prefixed ? prefix + model : model), label: model,
                    description: facts.isEmpty ? nil : facts, isDefault: saved?.isDefault)
            }
        }
        var picker = picker
        if let on = offered.first(where: { same($0.value, picker.current, prefix) }) {
            picker.current = on.value
        } else if !picker.current.isEmpty {
            offered.append(ConfigChoice(value: picker.current, label: bare(picker.current, prefix)))
        }
        picker.choices = offered
        return picker
    }

    /// The models the provider's chats started on lately, as `picker` names them.
    static func recent(_ recent: [RecentModel], paidBy: String, in picker: ConfigPicker) -> [RecentModel] {
        recent.filter { $0.provider == paidBy }.compactMap { used in
            picker.choices.first { same($0.value, used.model, prefix(paidBy)) }.map { RecentModel(model: $0.value) }
        }
    }

    private static func prefix(_ paidBy: String) -> String { "\(routePrefix)\(paidBy)/" }

    private static func bare(_ model: String, _ prefix: String) -> String {
        model.hasPrefix(prefix) ? String(model.dropFirst(prefix.count)) : model
    }

    private static func same(_ a: String, _ b: String, _ prefix: String) -> Bool {
        bare(a, prefix) == bare(b, prefix)
    }
}

extension ModelRoute {
    /// Context and price per million tokens, as the Mac's menu words them.
    func facts(of model: String) -> String {
        guard let facts = facts[model.hasSuffix("[1m]") ? String(model.dropLast(4)) : model] else { return "" }
        var words = [String(localized: "\(Format.tokens(facts.context)) context")]
        if let input = facts.input, let output = facts.output {
            let price = { (usd: Double) in usd.formatted(.number.precision(.fractionLength(0...2))) }
            words.append(String(localized: "$\(price(input))/$\(price(output)) per 1M"))
        }
        return words.joined(separator: " · ")
    }
}

extension ChatSession {
    private var listed: WorkspaceAgent? {
        Hub.shared.live(core).view?.workspace.agents?.first { $0.id == agentId }
    }

    /// The connected provider paying for the chat, when one does.
    var paidBy: String? { listed?.modelProvider }

    /// The chat's model picker with only the models it can move to.
    func offered(_ model: ConfigPicker?) -> ConfigPicker? {
        guard let model else { return nil }
        guard let listed, let paidBy else { return RoutedModels.own(model) }
        return RoutedModels.paid(model, agent: listed.provider, paidBy: paidBy, route: paidRoute)
    }

    func readPaidRoute() {
        guard let listed, let paidBy else { return }
        Task {
            do {
                let routes = try await openConnection().call(
                    PhoneCall.ModelRoutes.self,
                    RoutesParams(agent: listed.provider, current: paidBy, project: listed.project))
                paidRoute = routes.first { $0.id == paidBy }
            } catch {
                print("sikemux: could not read the provider's models: \(Sikemux.problem(error))")
            }
        }
    }
}
