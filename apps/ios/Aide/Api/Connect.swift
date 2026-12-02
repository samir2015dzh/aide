import Foundation

/// An error the core answered with (Connect's code, e.g. "invalid_argument"), or "unavailable" when it could not be
/// reached; reason is the key the app words in the person's language (localv1.ErrorReason), "" without one.
struct ApiError: Error, Equatable {
    let code: String
    let message: String
    var reason: String = ""
    var args: [String: String] = [:]
}

/// Connect over JSON to the core's LocalService on 127.0.0.1 (as the Android app's Connect.kt): unary calls and
/// server streams, with the core's bearer token.
final class ConnectClient {
    let base: URL
    let token: String
    let service = "aide.local.v1.LocalService"
    let session: URLSession

    init(port: Int, token: String) {
        base = URL(string: "http://127.0.0.1:\(port)")!
        self.token = token
        let c = URLSessionConfiguration.ephemeral
        c.timeoutIntervalForRequest = 30
        c.timeoutIntervalForResource = 24 * 3600 // a stream lasts while the app is in front
        session = URLSession(configuration: c)
    }

    func close() {
        session.invalidateAndCancel()
    }

    static let decoder = JSONDecoder()
    static let encoder: JSONEncoder = {
        let e = JSONEncoder()
        e.outputFormatting = [.sortedKeys]
        return e
    }()

    private func request(_ method: String, contentType: String, body: Data, timeout: TimeInterval) -> URLRequest {
        var r = URLRequest(url: base.appendingPathComponent("\(service)/\(method)"))
        r.httpMethod = "POST"
        r.httpBody = body
        r.timeoutInterval = timeout
        r.setValue(contentType, forHTTPHeaderField: "Content-Type")
        r.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        r.setValue("1", forHTTPHeaderField: "Connect-Protocol-Version")
        return r
    }

    /// One call: the answer decoded as Res, or an ApiError.
    func unary<Req: Encodable, Res: Decodable>(_ method: String, _ req: Req, timeout: TimeInterval = 30) async throws -> Res {
        let body = try Self.encoder.encode(req)
        let data: Data
        let res: URLResponse
        do {
            (data, res) = try await session.data(for: request(method, contentType: "application/json", body: body, timeout: timeout))
        } catch {
            throw ApiError(code: "unavailable", message: error.localizedDescription)
        }
        let status = (res as? HTTPURLResponse)?.statusCode ?? 0
        if status != 200 {
            throw Self.error(from: data) ?? ApiError(code: "unknown", message: "HTTP \(status)")
        }
        do {
            return try Self.decoder.decode(Res.self, from: data.isEmpty ? Data("{}".utf8) : data)
        } catch {
            throw ApiError(code: "internal", message: "unreadable answer to \(method): \(error)")
        }
    }

    /// A server stream: each message until the core ends it; an error ends it with ApiError.
    func stream<Req: Encodable, Res: Decodable>(_ method: String, _ req: Req) -> AsyncThrowingStream<Res, Error> {
        AsyncThrowingStream { cont in
            let task = Task {
                do {
                    let body = Self.envelope(flags: 0, payload: try Self.encoder.encode(req))
                    let (bytes, res) = try await self.session.bytes(for: self.request(method, contentType: "application/connect+json", body: body, timeout: 24 * 3600))
                    let status = (res as? HTTPURLResponse)?.statusCode ?? 0
                    if status != 200 {
                        var data = Data()
                        for try await b in bytes { data.append(b) }
                        throw Self.error(from: data) ?? ApiError(code: "unknown", message: "HTTP \(status)")
                    }
                    var buf = Data()
                    var needed = 5
                    var sawEnd = false
                    for try await b in bytes {
                        buf.append(b)
                        guard buf.count >= needed else { continue }
                        while let (flags, payload) = Self.nextEnvelope(&buf) {
                            if flags & 0x02 != 0 {
                                sawEnd = true
                                if let e = Self.endError(payload) { throw e }
                                cont.finish()
                                return
                            }
                            cont.yield(try Self.decoder.decode(Res.self, from: payload))
                        }
                        needed = Self.neededBytes(buf)
                    }
                    if !sawEnd {
                        throw ApiError(code: "unavailable", message: "stream ended unexpectedly")
                    }
                    cont.finish()
                } catch let e as ApiError {
                    cont.finish(throwing: e)
                } catch is CancellationError {
                    cont.finish()
                } catch {
                    cont.finish(throwing: ApiError(code: "unavailable", message: error.localizedDescription))
                }
            }
            cont.onTermination = { _ in task.cancel() }
        }
    }

    /// One Connect envelope: a flags byte, the length (big-endian), the message.
    static func envelope(flags: UInt8, payload: Data) -> Data {
        var d = Data([flags])
        let n = UInt32(payload.count).bigEndian
        withUnsafeBytes(of: n) { d.append(contentsOf: $0) }
        d.append(payload)
        return d
    }

    /// How many bytes must be buffered before the next complete envelope can be extracted.
    private static func neededBytes(_ buf: Data) -> Int {
        guard buf.count >= 5 else { return 5 }
        let s = buf.startIndex
        let size = Int(buf[s + 1]) << 24 | Int(buf[s + 2]) << 16 | Int(buf[s + 3]) << 8 | Int(buf[s + 4])
        return size >= 0 ? 5 + size : 5
    }

    /// The next whole envelope at the start of buf, taken off it; nil while it has not all come.
    static func nextEnvelope(_ buf: inout Data) -> (UInt8, Data)? {
        guard buf.count >= 5 else { return nil }
        let s = buf.startIndex
        let flags = buf[s]
        let size = Int(buf[s + 1]) << 24 | Int(buf[s + 2]) << 16 | Int(buf[s + 3]) << 8 | Int(buf[s + 4])
        guard size >= 0, buf.count >= 5 + size else { return nil }
        let payload = buf.subdata(in: s + 5 ..< s + 5 + size)
        buf.removeSubrange(s ..< s + 5 + size)
        return (flags, payload)
    }

    private struct WireError: Decodable {
        struct Detail: Decodable { let type: String?; let debug: Reason? }
        struct Reason: Decodable { let reason: String?; let args: [String: String]? }
        let code: String?
        let message: String?
        let details: [Detail]?
    }

    /// The error a non-200 answer carries, as connect-go puts it in JSON (the reason detail's message in "debug").
    static func error(from data: Data) -> ApiError? {
        guard let w = try? decoder.decode(WireError.self, from: data), let code = w.code else { return nil }
        let r = w.details?.first { ($0.type ?? "").hasSuffix("ErrorReason") }?.debug
        return ApiError(code: code, message: w.message ?? "", reason: r?.reason ?? "", args: r?.args ?? [:])
    }

    private struct End: Decodable {
        let error: WireError?
    }

    /// The error an end-of-stream message carries, if any.
    static func endError(_ payload: Data) -> ApiError? {
        guard let e = try? decoder.decode(End.self, from: payload), let w = e.error, let code = w.code else { return nil }
        let r = w.details?.first { ($0.type ?? "").hasSuffix("ErrorReason") }?.debug
        return ApiError(code: code, message: w.message ?? "", reason: r?.reason ?? "", args: r?.args ?? [:])
    }
}
