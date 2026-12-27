using System;

namespace Depot.Telemetry; //@ namespace Depot.Telemetry

public interface ISink<T> //@ interface ISink
{
    void Emit(T value); //@ method Emit
}

public partial class Recorder<T> : ISink<T> where T : struct //@ class Recorder
{
    public static int LiveCount = 0; //@ field LiveCount
    private T? _last; //@ field _last
    public event EventHandler Flushed; //@ event Flushed
    public required string Channel { get; init; } //@ property Channel

    public void Emit(T value) //@ method Emit
    {
        _last = value; //! use _last
        LiveCount++; //! use LiveCount
        void NotifyAll() { Flushed?.Invoke(this, EventArgs.Empty); } //@ localfunction NotifyAll
        NotifyAll(); //! call NotifyAll
    }
}

public record struct Sample(double Reading); //@ record Sample

public record Snapshot //@ record Snapshot
{
    public long Ticks { get; init; } //@ property Ticks
}

internal enum Severity : byte { Info, Fatal } //@ enum Severity
