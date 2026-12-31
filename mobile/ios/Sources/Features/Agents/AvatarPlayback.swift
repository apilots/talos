import Foundation

/// A tap briefly changes the pose without restarting the underlying activity.
struct AvatarPlayback {
    private var start: Date
    private var track: String
    private let idleLift: Double
    private var reaction: (track: String, start: Date, duration: Double)?
    private var transition: (frame: [Double], start: Date, duration: Double)?

    init(track: String, at now: Date, idleLift: Double = 1) {
        self.idleLift = idleLift
        self.track = track
        start = now
    }

    mutating func change(to next: String, at now: Date) {
        let previous = frame(at: now)
        self = Self(track: next, at: now, idleLift: idleLift)
        if let previous { transition = (previous, now, 0.28) }
    }

    mutating func tap(at now: Date, doubleTap: Bool = false) {
        guard let status = TeamActivity(rawValue: track) else { return }
        let action: String
        switch status {
        case .offline, .paused, .completed: return
        case .thinking: action = "glance"
        case .failed: action = "shake"
        case .idle:
            let quick = doubleTap || (reaction.map { now.timeIntervalSince($0.start) < 0.65 } ?? false)
            let choices = quick ? ["startle", "shake", "hop"] : ["wink", "nod", "laugh"]
            action = choices.randomElement() ?? "nod"
        default: action = "nod"
        }
        guard let duration = AvatarMotion.shared.durations[action] else { return }
        if let previous = frame(at: now) { transition = (previous, now, 0.1) }
        reaction = (status == .idle ? "gesture-" + action : "reaction-" + track, now, duration)
    }

    func frame(at now: Date) -> [Double]? {
        let motion = AvatarMotion.shared
        guard var pose = motion.frame(track: track, elapsed: now.timeIntervalSince(start)) else { return nil }
        if track == "idle" { pose[1] *= idleLift }
        if let reaction {
            let age = now.timeIntervalSince(reaction.start)
            if age < reaction.duration, let overlay = motion.frame(track: reaction.track, elapsed: age) {
                pose = blend(overlay, pose, (age - reaction.duration + 0.15) / 0.15)
            }
        }
        if let transition {
            return blend(transition.frame, pose, now.timeIntervalSince(transition.start) / transition.duration)
        }
        return pose
    }

    private func blend(_ from: [Double], _ to: [Double], _ t: Double) -> [Double] {
        guard t > 0 else { return from }
        guard t < 1, from.count == to.count else { return to }
        let amount = t * t * (3 - 2 * t)
        return from.indices.map { index in
            // Character expressions are atlas indices, not coordinates.
            if index == 5 { return amount < 0.5 ? from[index] : to[index] }
            return from[index] + (to[index] - from[index]) * amount
        }
    }
}
