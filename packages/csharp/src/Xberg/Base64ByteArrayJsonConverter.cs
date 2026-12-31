#nullable enable

using System;
using System.Collections.Generic;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Xberg;

/// <summary>
/// Writes byte arrays as Base64 strings. Reads Base64 strings and JSON integer arrays.
/// </summary>
public sealed class Base64ByteArrayJsonConverter : JsonConverter<byte[]?>
{
    /// <summary>
    /// Reads a byte array from a Base64 string or a JSON integer array.
    /// </summary>
    public override byte[]? Read(
        ref Utf8JsonReader reader,
        Type typeToConvert,
        JsonSerializerOptions options)
    {
        if (reader.TokenType == JsonTokenType.Null)
        {
            return null;
        }

        if (reader.TokenType != JsonTokenType.StartArray)
        {
            return reader.GetBytesFromBase64();
        }

        var bytes = new List<byte>();
        while (reader.Read() && reader.TokenType != JsonTokenType.EndArray)
        {
            bytes.Add(reader.GetByte());
        }

        return bytes.ToArray();
    }

    /// <summary>
    /// Writes a byte array as a Base64 string.
    /// </summary>
    public override void Write(
        Utf8JsonWriter writer,
        byte[]? value,
        JsonSerializerOptions options)
    {
        if (value is null)
        {
            writer.WriteNullValue();
            return;
        }

        writer.WriteBase64StringValue(value);
    }
}
