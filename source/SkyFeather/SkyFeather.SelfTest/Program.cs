using SkyFeather;

using var pen = new SyntheticPen();
var hover = new PenSample(15091, 9432, 0, false, false, false, true, 0, 0, 1);
pen.Inject(hover, 0);
pen.Inject(hover with { InRange = false, ScanTime = 2 }, 0);
Console.WriteLine("SYNTHETIC_PEN_OK");
