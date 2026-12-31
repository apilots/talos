#if os(iOS)
import AgentsFeature
import SwiftUI
import TalosModels
import TalosUI

/// All subsequent reads and writes keep the Computer that owns this team.
struct AgentTeamsHome: View {
    let scope: SessionScope
    let search: String
    var embedded = false

    var body: some View {
        if let service = scope.service as? any AgentTeamServing {
            TeamListView(service: service, sessions: scope.service, computerName: scope.computerName,
                         search: search, embedded: embedded, isCurrent: { scope.drafts.isCurrent },
                         explain: { scope.explain($0, fallback: $1) }) { team, members, member in
                TeamChatView(scope: scope, team: team, members: members, member: member)
            }
        } else {
            ContentUnavailableView("暂时无法获取助手。", systemImage: "person.2")
        }
    }
}
#endif
