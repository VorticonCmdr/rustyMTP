use crate::error::{MtpError, Result};
use crate::protocol::codec::{WireReader, WireWriter};
use crate::protocol::codes::{
    CONTAINER_LEN_STREAMING, ContainerType, OperationCode, ResponseCode,
};

/// Size in bytes of the standard PTP/MTP USB container header.
pub const CONTAINER_HEADER_LEN: usize = 12;

/// Maximum number of 32-bit parameters in a Command or Response container.
pub const MAX_CONTAINER_PARAMS: usize = 5;

/// 12-byte PTP/MTP USB container header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerHeader {
    /// Total container length including header, or `0xFFFF_FFFF` when streaming/overflowing 32 bits.
    pub length: u32,
    /// Container type (`Command`, `Data`, `Response`, `Event`).
    pub container_type: ContainerType,
    /// Operation, response, or event code.
    pub code: u16,
    /// Session-scoped transaction identifier.
    pub transaction_id: u32,
}

impl ContainerHeader {
    /// Append this header in little-endian wire format to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.length.to_le_bytes());
        out.extend_from_slice(&self.container_type.as_u16().to_le_bytes());
        out.extend_from_slice(&self.code.to_le_bytes());
        out.extend_from_slice(&self.transaction_id.to_le_bytes());
    }

    /// Decode a 12-byte container header from the beginning of `bytes`.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < CONTAINER_HEADER_LEN {
            return Err(MtpError::Protocol(format!(
                "container header too short: expected {CONTAINER_HEADER_LEN} bytes, got {}",
                bytes.len()
            )));
        }
        let mut reader = WireReader::new(&bytes[..CONTAINER_HEADER_LEN]);
        let length = reader.read_u32()?;
        let container_type = ContainerType::from_u16(reader.read_u16()?);
        let code = reader.read_u16()?;
        let transaction_id = reader.read_u32()?;
        Ok(Self {
            length,
            container_type,
            code,
            transaction_id,
        })
    }
}

/// PTP/MTP Command phase container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandContainer {
    /// Operation to invoke on the device.
    pub code: OperationCode,
    /// Transaction ID for correlating command, data, and response phases.
    pub transaction_id: u32,
    /// Up to 5 operation parameters.
    pub params: Vec<u32>,
}

impl CommandContainer {
    /// Encode the command container into little-endian wire bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.params.len() > MAX_CONTAINER_PARAMS {
            return Err(MtpError::InvalidArgument(format!(
                "MTP command accepts at most {MAX_CONTAINER_PARAMS} parameters, got {}",
                self.params.len()
            )));
        }
        let length = (CONTAINER_HEADER_LEN + self.params.len() * 4) as u32;
        let mut writer = WireWriter::with_capacity(length as usize);
        writer.write_u32(length);
        writer.write_u16(ContainerType::Command.as_u16());
        writer.write_u16(self.code.as_u16());
        writer.write_u32(self.transaction_id);
        for &param in &self.params {
            writer.write_u32(param);
        }
        Ok(writer.into_bytes())
    }

    /// Decode a command container from wire bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let header = ContainerHeader::decode(bytes)?;
        if header.container_type != ContainerType::Command {
            return Err(MtpError::Protocol(format!(
                "expected Command container, got {:?}",
                header.container_type
            )));
        }
        let expected_len = header.length as usize;
        if expected_len < CONTAINER_HEADER_LEN || bytes.len() < expected_len {
            return Err(MtpError::Protocol(format!(
                "invalid command container length {expected_len} (buffer {})",
                bytes.len()
            )));
        }
        let param_bytes = expected_len - CONTAINER_HEADER_LEN;
        if param_bytes % 4 != 0 || param_bytes / 4 > MAX_CONTAINER_PARAMS {
            return Err(MtpError::Protocol(format!(
                "invalid command parameter byte count {param_bytes}"
            )));
        }
        let mut reader = WireReader::new(&bytes[CONTAINER_HEADER_LEN..expected_len]);
        let mut params = Vec::with_capacity(param_bytes / 4);
        for _ in 0..(param_bytes / 4) {
            params.push(reader.read_u32()?);
        }
        Ok(Self {
            code: OperationCode::from_u16(header.code),
            transaction_id: header.transaction_id,
            params,
        })
    }
}

/// PTP/MTP Response phase container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseContainer {
    /// Result code for the transaction.
    pub code: ResponseCode,
    /// Transaction ID matching the originating command.
    pub transaction_id: u32,
    /// Up to 5 response parameters (e.g., allocated handle or byte count).
    pub params: Vec<u32>,
}

impl ResponseContainer {
    /// Encode the response container into little-endian wire bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.params.len() > MAX_CONTAINER_PARAMS {
            return Err(MtpError::InvalidArgument(format!(
                "MTP response accepts at most {MAX_CONTAINER_PARAMS} parameters, got {}",
                self.params.len()
            )));
        }
        let length = (CONTAINER_HEADER_LEN + self.params.len() * 4) as u32;
        let mut writer = WireWriter::with_capacity(length as usize);
        writer.write_u32(length);
        writer.write_u16(ContainerType::Response.as_u16());
        writer.write_u16(self.code.as_u16());
        writer.write_u32(self.transaction_id);
        for &param in &self.params {
            writer.write_u32(param);
        }
        Ok(writer.into_bytes())
    }

    /// Decode a response container from wire bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let header = ContainerHeader::decode(bytes)?;
        if header.container_type != ContainerType::Response {
            return Err(MtpError::Protocol(format!(
                "expected Response container, got {:?}",
                header.container_type
            )));
        }
        let expected_len = header.length as usize;
        if expected_len < CONTAINER_HEADER_LEN || bytes.len() < expected_len {
            return Err(MtpError::Protocol(format!(
                "invalid response container length {expected_len} (buffer {})",
                bytes.len()
            )));
        }
        let param_bytes = expected_len - CONTAINER_HEADER_LEN;
        if param_bytes % 4 != 0 || param_bytes / 4 > MAX_CONTAINER_PARAMS {
            return Err(MtpError::Protocol(format!(
                "invalid response parameter byte count {param_bytes}"
            )));
        }
        let mut reader = WireReader::new(&bytes[CONTAINER_HEADER_LEN..expected_len]);
        let mut params = Vec::with_capacity(param_bytes / 4);
        for _ in 0..(param_bytes / 4) {
            params.push(reader.read_u32()?);
        }
        Ok(Self {
            code: ResponseCode::from_u16(header.code),
            transaction_id: header.transaction_id,
            params,
        })
    }
}

/// Compute the 32-bit length field for a Data container given its `payload_len`.
///
/// Returns `0xFFFF_FFFF` (`CONTAINER_LEN_STREAMING`) whenever `payload_len + 12 >= 0xFFFF_FFFF`,
/// signaling a >4 GiB / streaming data phase per MTP USB bulk transport rules.
pub fn data_container_length(payload_len: u64) -> u32 {
    let total = payload_len.saturating_add(CONTAINER_HEADER_LEN as u64);
    if total >= CONTAINER_LEN_STREAMING as u64 {
        CONTAINER_LEN_STREAMING
    } else {
        total as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_and_response_round_trip() {
        let cmd = CommandContainer {
            code: OperationCode::GetObjectHandles,
            transaction_id: 42,
            params: vec![0x0001_0001, 0x0000_0000, 0xFFFF_FFFF],
        };
        let encoded = cmd.encode().unwrap();
        assert_eq!(encoded.len(), 24);
        let decoded = CommandContainer::decode(&encoded).unwrap();
        assert_eq!(decoded, cmd);

        let resp = ResponseContainer {
            code: ResponseCode::Ok,
            transaction_id: 42,
            params: vec![0x0001_0001, 0x0000_0000, 0x0000_0009],
        };
        let encoded = resp.encode().unwrap();
        let decoded = ResponseContainer::decode(&encoded).unwrap();
        assert_eq!(decoded, resp);
    }

    #[test]
    fn command_rejects_over_five_params() {
        let cmd = CommandContainer {
            code: OperationCode::GetDeviceInfo,
            transaction_id: 1,
            params: vec![1, 2, 3, 4, 5, 6],
        };
        assert!(matches!(cmd.encode(), Err(MtpError::InvalidArgument(_))));
    }

    #[test]
    fn data_container_length_boundary() {
        let max_exact_payload = (CONTAINER_LEN_STREAMING as u64) - (CONTAINER_HEADER_LEN as u64) - 1;
        assert_eq!(
            data_container_length(max_exact_payload),
            CONTAINER_LEN_STREAMING - 1
        );
        assert_eq!(
            data_container_length(max_exact_payload + 1),
            CONTAINER_LEN_STREAMING
        );
        assert_eq!(
            data_container_length(5 * 1024 * 1024 * 1024),
            CONTAINER_LEN_STREAMING
        );
    }
}
