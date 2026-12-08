import Foundation

/// Failure categories the platform layer can raise.
///
/// The sets are deliberately the same ones the macOS helper already reports, so the
/// host and the model see identical error codes on every platform. A platform
/// implementation never invents its own vocabulary.
enum PlatformError: Error, CustomStringConvertible {
    /// The request itself is malformed.
    case invalidArgument(String)
    /// A window id, element token, or application no longer exists.
    case notFound(String)
    /// An OS permission or integrity boundary blocks the action.
    case permission(String)
    /// The operation was attempted and failed.
    case operation(String)

    var code: String {
        switch self {
        case .invalidArgument: return "INVALID_ARGUMENT"
        case .notFound: return "NOT_FOUND"
        case .permission: return "PERMISSION_REQUIRED"
        case .operation: return "OPERATION_FAILED"
        }
    }

    var description: String {
        switch self {
        case .invalidArgument(let message), .notFound(let message),
             .permission(let message), .operation(let message):
            return message
        }
    }
}
