import Compression
import Foundation

for index in 0..<4 {
    let source = try Data(contentsOf: URL(fileURLWithPath: "\(index).lzfse"))
    let expected = try Data(contentsOf: URL(fileURLWithPath: "\(index).raw"))
    var decoded = [UInt8](repeating: 0, count: expected.count + 1)
    let size = source.withUnsafeBytes { input in
        decoded.withUnsafeMutableBufferPointer { output in
            compression_decode_buffer(output.baseAddress!, output.count,
                                      input.bindMemory(to: UInt8.self).baseAddress!, input.count,
                                      nil, COMPRESSION_LZFSE)
        }
    }
    precondition(size == expected.count && expected.elementsEqual(decoded.prefix(size)),
                 "Apple Compression mismatch in sample \(index)")
}
