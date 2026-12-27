using System;
using System.Collections.Generic;
using System.Threading.Tasks;

namespace Depot.Inventory //@ namespace Depot.Inventory
{
    public enum StockLevel //@ enum StockLevel
    {
        Empty, //@ enumerator Empty
        Plenty = 10, //@ enumerator Plenty
    }

    public delegate void StockChanged(Item item, int delta); //@ delegate StockChanged

    public interface IRestockable //@ interface IRestockable
    {
        int ReorderPoint { get; } //@ property ReorderPoint
        void Restock(int amount); //@ method Restock
    }

    public readonly struct Money //@ struct Money
    {
        public readonly decimal Amount; //@ field Amount
        public Money(decimal amount) { Amount = amount; } //@ constructor Money
        public static Money operator +(Money a, Money b) => new Money(a.Amount + b.Amount); //! use Money
    }

    public record Supplier(string Company, string Country); //@ record Supplier

    [Serializable]
    public abstract class Item //@ class Item
    {
        public const int MaxStack = 99; //@ const MaxStack
        internal static readonly TimeSpan AuditInterval = TimeSpan.FromDays(7); //@ field AuditInterval
        private readonly List<string> _tags = new List<string>(); //@ field _tags
        protected int quantity; //@ field quantity
        private int _low, _high; //@ field _low, field _high

        public event StockChanged Changed; //@ event Changed

        public string Sku { get; set; } //@ property Sku
        public string Label { get; } = "none"; //@ property Label
        public bool IsEmpty => quantity == 0; //@ property IsEmpty
        public int Quantity //@ property Quantity
        {
            get { return quantity; }
            protected set { quantity = value; }
        }
        public string this[int index] => _tags[index]; //! use _tags

        protected Item(string sku) //@ constructor Item
        {
            Sku = sku; //! use Sku
            AddTag(sku); //! call AddTag
        }

        public abstract decimal ComputePrice(int count); //@ method ComputePrice

        public void AddTag(string tag) //@ method AddTag
        {
            _tags.Add(tag);
            Changed?.Invoke(this, 1); //! use Changed
        }

        public T FindMeta<T>(string key) where T : class //@ method FindMeta
        {
            return default(T);
        }

        public override string ToString() => Sku + Label; //@ method ToString

        private static int ClampCount(int value) => Math.Min(value, MaxStack); //@ method ClampCount

        public class Builder //@ class Builder
        {
            private Item _pending; //@ field _pending
            public Item Build() { return _pending; } //@ method Build
            public enum Stage { Draft, Final } //@ enum Stage
        }
    }

    public sealed class Crate : Item, IRestockable //@ class Crate
    {
        public Crate() : base("crate") { } //@ constructor Crate
        public int ReorderPoint { get { return 5; } } //@ property ReorderPoint

        [Obsolete("use RestockAsync")]
        public void Restock(int amount) //@ method Restock
        {
            quantity += ClampCount(amount); //! call ClampCount
        }

        public async Task<int> RestockAsync(int amount) //@ method RestockAsync
        {
            await Task.Delay(1);
            Restock(amount); //! call Restock
            return ComputeTotal(amount, 2); //! call ComputeTotal
        }

        public override decimal ComputePrice(int count) //@ method ComputePrice
        {
            var builder = new Builder(); //! use Builder
            return count * 2m;
        }

        int ComputeTotal(int a, int b) { return a * b; } //@ method ComputeTotal
    }

    public static class ItemExtensions //@ class ItemExtensions
    {
        public static bool IsCrate(this Item item) => item is Crate; //@ method IsCrate
    }
}
