import Foundation
import StoreKit

private let product = "com.hevlich.mimvox.commercial"

// The numbers of Rust's `entitlement` and `bought`.
private enum Owns: Int32 { case no = 0, yes = 1, revoked = 2 }
private enum Bought: Int32 { case done = 0, cancelled = 1, pending = 2, failed = 3 }

typealias Changed = @convention(c) @Sendable (Int32, UnsafePointer<CChar>, UnsafePointer<CChar>) -> Void
typealias Answered = @convention(c) @Sendable (UInt, Int32, UnsafePointer<CChar>) -> Void

/// Only what Apple signed counts; a refund leaves the purchase here with its date.
private func entitlement() async -> (Owns, String, String) {
    for await result in Transaction.currentEntitlements {
        if case .verified(let bought) = result, bought.productID == product, bought.revocationDate == nil {
            return (.yes, String(bought.originalID), result.jwsRepresentation)
        }
    }
    if case .verified(let last) = await Transaction.latest(for: product), last.revocationDate != nil {
        return (.revoked, "", "")
    }
    return (.no, "", "")
}

private func tell(_ changed: Changed) async {
    let (owns, original, signed) = await entitlement()
    changed(owns.rawValue, original, signed)
}

@_cdecl("mimvox_store_watch")
func watch(_ changed: @escaping Changed) {
    Task.detached {
        await tell(changed)
        for await update in Transaction.updates {
            if case .verified(let transaction) = update {
                await transaction.finish()
            }
            await tell(changed)
        }
    }
}

@_cdecl("mimvox_store_price")
func price(_ id: UInt, _ answered: @escaping Answered) {
    Task.detached {
        do {
            if let found = try await Product.products(for: [product]).first {
                answered(id, 0, found.displayPrice)
            } else {
                answered(id, 1, "the App Store does not know the product")
            }
        } catch {
            answered(id, 1, "\(error)")
        }
    }
}

@_cdecl("mimvox_store_buy")
func buy(_ id: UInt, _ changed: @escaping Changed, _ answered: @escaping Answered) {
    Task { @MainActor in
        do {
            guard let found = try await Product.products(for: [product]).first else {
                return answered(id, Bought.failed.rawValue, "the App Store does not know the product")
            }
            switch try await found.purchase() {
            case .success(.verified(let transaction)):
                await transaction.finish()
                await tell(changed)
                answered(id, Bought.done.rawValue, "")
            case .success(.unverified(_, let error)):
                answered(id, Bought.failed.rawValue, "\(error)")
            case .pending:
                answered(id, Bought.pending.rawValue, "")
            case .userCancelled:
                answered(id, Bought.cancelled.rawValue, "")
            @unknown default:
                answered(id, Bought.failed.rawValue, "an answer this version does not know")
            }
        } catch StoreKitError.userCancelled {
            answered(id, Bought.cancelled.rawValue, "")
        } catch {
            answered(id, Bought.failed.rawValue, "\(error)")
        }
    }
}

/// Asks for the Apple Account's password, so only when the user presses Restore.
@_cdecl("mimvox_store_restore")
func restore(_ id: UInt, _ changed: @escaping Changed, _ answered: @escaping Answered) {
    Task { @MainActor in
        do {
            try await AppStore.sync()
            await tell(changed)
            answered(id, 0, "")
        } catch StoreKitError.userCancelled {
            answered(id, 2, "")
        } catch {
            answered(id, 1, "\(error)")
        }
    }
}
