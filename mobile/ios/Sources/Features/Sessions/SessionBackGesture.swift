#if os(iOS)
import SwiftUI
import UIKit

/// The custom header hides the navigation bar. Reuse UIKit's interactive
/// edge transition, without attaching a horizontal drag to the transcript.
struct SessionBackGesture: UIViewControllerRepresentable {
    func makeUIViewController(context: Context) -> Controller { Controller() }
    func updateUIViewController(_ controller: Controller, context: Context) {}

    final class Controller: UIViewController, UIGestureRecognizerDelegate {
        private weak var gesture: UIGestureRecognizer?
        private weak var previous: UIGestureRecognizerDelegate?
        private var wasEnabled = false

        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            guard let navigationController, navigationController.viewControllers.count > 1,
                  let recognizer = navigationController.interactivePopGestureRecognizer,
                  recognizer.delegate !== self else { return }
            gesture = recognizer
            previous = recognizer.delegate
            wasEnabled = recognizer.isEnabled
            recognizer.delegate = self
            recognizer.isEnabled = true
        }

        func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
            guard let navigationController else { return false }
            return navigationController.viewControllers.count > 1 && navigationController.transitionCoordinator == nil
                && navigationController.presentedViewController == nil
        }

        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            guard let gesture, gesture.delegate === self else { return }
            gesture.delegate = previous
            gesture.isEnabled = wasEnabled
        }
    }
}
#endif
