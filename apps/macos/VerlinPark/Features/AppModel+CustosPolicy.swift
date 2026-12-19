import Foundation

extension AppModel {
    // MARK: - Project CUSTOS policy presentation

    var canSaveCustosPolicy: Bool {
        guard let projectID = selectedProjectID,
              custosStatusProjectID == projectID,
              let status = custosStatus,
              status.projectID == projectID,
              status.policy != nil,
              !custosStatusBusy,
              !custosSaveBusy
        else {
            return false
        }
        return custosDraft.validationIssue == nil && custosDraft.hasChanges
    }

    var custosAcknowledgementStatusLine: String {
        guard let policy = custosStatus?.policy else {
            return "Policy unavailable from the daemon."
        }
        if custosDraft.observerUnattendedAck {
            if custosDraft.acknowledgementWillRecordNewTimestamp {
                return "A new acknowledgement timestamp will be recorded when you save."
            }
            return policy.observerAcknowledgementLabel
        }
        if policy.observerUnattendedAck {
            return "Saving will clear the recorded acknowledgement."
        }
        return "Observer is not acknowledged for this project."
    }
}
