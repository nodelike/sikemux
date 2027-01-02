import SwiftUI
import UIKit

/// Sikemux in the share menu. It sends nothing yet, so it says so rather than taking what was shared.
final class ShareViewController: UIViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        Theme.registerFonts()
        let card = ShareView(openApp: { [weak self] in self?.openApp() }, done: { [weak self] in self?.close() })
        let sheet = UIHostingController(rootView: card)
        addChild(sheet)
        sheet.view.frame = view.bounds
        sheet.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(sheet.view)
        sheet.didMove(toParent: self)
    }

    /// iOS gives share extensions no call of their own for opening the app, so this asks the application above them.
    private func openApp() {
        guard let scheme = Bundle.main.object(forInfoDictionaryKey: "SikemuxURLScheme") as? String,
            let app = URL(string: "\(scheme)://")
        else { return close() }
        var above: UIResponder? = self
        while let responder = above {
            if let application = responder as? UIApplication {
                application.open(app, options: [:]) { [weak self] _ in self?.close() }
                return
            }
            above = responder.next
        }
        close()
    }

    /// Cancelled rather than completed: nothing that was shared went anywhere.
    private func close() {
        extensionContext?.cancelRequest(withError: NSError(domain: NSCocoaErrorDomain, code: NSUserCancelledError))
    }
}
