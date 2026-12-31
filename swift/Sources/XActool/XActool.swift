import Foundation
import CXActool

public enum TargetDevice: String, Sendable { case iphone, ipad, mac }

public protocol SVGRasterizer: Sendable {
    /// Return premultiplied BGRA, top to bottom, without row padding.
    func rasterize(svgData: Data, pixelWidth: UInt32, pixelHeight: UInt32) throws -> [UInt8]
}

public struct CompileResult: Sendable {
    public let carData: Data
    public let infoPlist: Data
    public let looseFiles: [String: Data]
    public let warnings: [String]
}

public struct ACToolError: Error, Sendable, CustomStringConvertible {
    public let output: Data
    public let exitCode = 1
    public var description: String { String(decoding: output, as: UTF8.self) }
}

private final class Invocation {
    let rasterizer: (any SVGRasterizer)?
    var files = [String: Data]()
    var info = Data()
    var warnings = [String]()
    var report = Data()
    var failure: Error?

    init(_ rasterizer: (any SVGRasterizer)?) {
        self.rasterizer = rasterizer
    }

    private static func context(_ pointer: UnsafeMutableRawPointer?) -> Invocation {
        Unmanaged<Invocation>.fromOpaque(pointer!).takeUnretainedValue()
    }

    private static let output: XACOutput = { ctx, kind, name, size, bytes, count in
        let call = context(ctx)
        let data = Data(bytes: bytes!, count: count)
        switch kind {
        case 0:
            let path = String(decoding: UnsafeBufferPointer(start: name, count: size), as: UTF8.self)
            call.files[path] = data
        case 1: call.info = data
        case 2: call.warnings.append(String(decoding: data, as: UTF8.self))
        default: call.report = data
        }
    }

    private static let render: XACRender = { ctx, bytes, size, w, h, out, length in
        let call = context(ctx)
        do {
            let bgra = try call.rasterizer!.rasterize(
                svgData: Data(bytes: bytes!, count: size), pixelWidth: w, pixelHeight: h)
            guard bgra.count == length else { return false }
            for i in stride(from: 0, to: length, by: 4) {
                out![i] = bgra[i + 2]
                out![i + 1] = bgra[i + 1]
                out![i + 2] = bgra[i]
                out![i + 3] = bgra[i + 3]
            }
            return true
        } catch {
            call.failure = error
            return false
        }
    }

    func run(_ request: [String: Any]) throws {
        let data = try JSONSerialization.data(withJSONObject: request)
        let ok = data.withUnsafeBytes { bytes in
            xactool_run(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count,
                        Unmanaged.passUnretained(self).toOpaque(), Self.output,
                        rasterizer == nil ? nil : Self.render)
        }
        if let failure { throw failure }
        if !ok { throw ACToolError(output: report) }
    }
}

public struct XCAssetCompiler: Sendable {
    public var deploymentTarget: String
    public var svgRasterizer: (any SVGRasterizer)?
    public var targetDevices: Set<TargetDevice>

    public init(deploymentTarget: String, svgRasterizer: (any SVGRasterizer)? = nil,
                targetDevices: Set<TargetDevice> = []) {
        self.deploymentTarget = deploymentTarget
        self.svgRasterizer = svgRasterizer
        self.targetDevices = targetDevices
    }

    public func compile(catalog: URL) async throws -> CompileResult {
        try build([catalog], icon: nil, auto: true)
    }

    public func compile(catalogs: [URL], appIcon: String?) async throws -> CompileResult {
        try build(catalogs, icon: appIcon, auto: false)
    }

    private func build(_ catalogs: [URL], icon: String?, auto: Bool) throws -> CompileResult {
        guard catalogs.allSatisfy(\.isFileURL) else { throw CocoaError(.fileReadUnsupportedScheme) }
        let call = Invocation(svgRasterizer)
        var request: [String: Any] = ["mode": "Catalogs", "inputs": catalogs.map(\.path),
                                      "target": deploymentTarget, "devices": targetDevices.map(\.rawValue),
                                      "auto": auto]
        request["icon"] = icon
        try call.run(request)
        guard let car = call.files.removeValue(forKey: "Assets.car") else {
            throw CocoaError(.fileReadCorruptFile)
        }
        return CompileResult(carData: car, infoPlist: call.info, looseFiles: call.files, warnings: call.warnings)
    }
}

public struct ACTool: Sendable {
    public let arguments: [String]
    public init(arguments: [String]) { self.arguments = arguments }
    public func run(workingDirectory: URL) async throws -> Data {
        guard workingDirectory.isFileURL else { throw CocoaError(.fileReadUnsupportedScheme) }
        let call = Invocation(nil)
        try call.run(["mode": "Tool", "arguments": arguments, "directory": workingDirectory.path])
        return call.report
    }
}
