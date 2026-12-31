import Foundation
import Testing
import XActool

private struct Rasterizer: SVGRasterizer {
    func rasterize(svgData: Data, pixelWidth: UInt32, pixelHeight: UInt32) throws -> [UInt8] {
        #expect(!svgData.isEmpty)
        #expect((1...3).contains(pixelWidth) && pixelHeight == pixelWidth)
        return Array(repeating: 255, count: Int(pixelWidth * pixelHeight) * 4)
    }
}

@Test func compileInMemoryAndOnDisk() async throws {
    let fm = FileManager.default
    let root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    let catalog = root.appendingPathComponent("A.xcassets")
    let set = catalog.appendingPathComponent("Logo.imageset")
    try fm.createDirectory(at: set, withIntermediateDirectories: true)
    defer { try? fm.removeItem(at: root) }
    try Data(#"{"images":[{"filename":"logo.svg"}]}"#.utf8).write(to: set.appendingPathComponent("Contents.json"))
    try Data(#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><rect width="1" height="1" fill="white"/></svg>"#.utf8)
        .write(to: set.appendingPathComponent("logo.svg"))
    let compiler = XCAssetCompiler(deploymentTarget: "17.0", svgRasterizer: Rasterizer())
    let result = try await compiler.compile(catalog: catalog)
    #expect(result.carData.starts(with: "BOMStore".utf8))
    #expect(result.looseFiles.isEmpty)
    #expect(!fm.fileExists(atPath: root.appendingPathComponent("out").path))
    let tool = ACTool(arguments: ["--minimum-deployment-target", "17.0", "--compile", "out", "A.xcassets"])
    let report = try await tool.run(workingDirectory: root)
    #expect(!report.isEmpty)
    let disk = try Data(contentsOf: root.appendingPathComponent("out/Assets.car"))
    #expect(result.carData == disk)

    let desktop = XCAssetCompiler(deploymentTarget: "14.0", svgRasterizer: Rasterizer(), targetDevices: [.mac])
    let desktopResult = try await desktop.compile(catalog: catalog)
    #expect(desktopResult.carData.range(of: Data("macosx".utf8)) != nil)
    let desktopTool = ACTool(arguments: ["--platform", "macosx", "--minimum-deployment-target", "14.0", "--compile", "desktop", "A.xcassets"])
    _ = try await desktopTool.run(workingDirectory: root)
    let desktopDisk = try Data(contentsOf: root.appendingPathComponent("desktop/Assets.car"))
    #expect(desktopResult.carData == desktopDisk)
}
