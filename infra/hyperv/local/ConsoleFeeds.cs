using Google.Protobuf;
using Grpc.Core;
using Ludius.V1;

// The archived Hyper-V adapter predates the standalone console's two read RPCs.
sealed partial class AgentService
{
    public override Task<ListVmsResult> ListVms(ListVmsRequest request, ServerCallContext ctx)
    {
        var result = new ListVmsResult();
        foreach (var vm in hv.ListVms())
            result.Vms.Add(new Ludius.V1.VmInfo { Name = vm.Name, State = vm.State, Width = vm.Width, Height = vm.Height });
        return Task.FromResult(result);
    }

    public override Task<FrameResult> Frame(FrameRequest request, ServerCallContext ctx) =>
        Task.FromResult(new FrameResult { Jpeg = ByteString.CopyFrom(hv.Frame(request.Vm, Math.Clamp(request.MaxWidth, 160, 1920))) });
}
